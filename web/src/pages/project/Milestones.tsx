import { useState } from "react";
import { Link, useNavigate } from "react-router-dom";
import { useTranslation } from "react-i18next";
import { useQuery, useQueryClient } from "../../api/query";
import { CalendarDays, CheckCircle2, CircleDashed, Milestone as MilestoneIcon, Plus, RotateCcw } from "lucide-react";
import { api, type S } from "../../api/client";
import { day } from "../../words";
import { Avatar, Empty, Field, FilterTabs, ListHead, Q, StateBadge, UserLink, useNamed } from "../../components/ui";
import { Segmented, Select } from "../../components/controls";
import { Choice, CreatePage, MarkdownField } from "../../components/Create";
import { DateField } from "../../components/DateField";
import { DetailHead } from "../../components/DetailHead";
import { useListAddress } from "../../components/listAddress";
import { Markdown } from "../../components/Markdown";
import { issueLook } from "../../components/states";
import { useConfirm } from "../../shell/dialog";
import { useOneColumn } from "../../shell/media";
import { usePref } from "../../shell/theme";
import { usePageTitle } from "../../shell/title";
import { useToast } from "../../shell/toast";
import { Calendar } from "./milestones/Calendar";
import { Road } from "./milestones/Road";
import { canClose, datesOf, doneOf, Items, lateBy, leftOf, overdue, Parts, progressOf, recount, useMilestones, When, type M } from "./milestones/stands";
import type { Ctx } from "./Project";

export { canClose, nextMilestone, overdue, progressOf, useMilestones } from "./milestones/stands";

type View = "list" | "calendar";

/** The closed ones that All shows at first: those before are a click away. */
const RECENT = 5;

export function MilestonesPage({ ctx }: { ctx: Ctx }) {
  const { t } = useTranslation("milestones");
  const { params, set } = useListAddress();
  const asked = params.get("state");
  const state = asked === "closed" || asked === "all" ? asked : "active";
  const [last, keep] = usePref<View>("milestones.view", "list");
  const seen = params.get("view");
  const view: View = seen === "calendar" || seen === "list" ? seen : last;
  const [whole, setWhole] = useState(false);
  // one list for the three tabs, as an issue's filters have it
  const q = useMilestones(ctx.p.id, "all");
  // the same page, its closed ones: how it shows them stays
  const closedOnes = new URLSearchParams(params);
  closedOnes.set("state", "closed");
  const qc = useQueryClient();
  const toast = useToast();
  const close = async (m: M) => {
    try {
      await api.put(`/projects/${ctx.p.id}/milestones/${m.id}`, { state: "closed" });
      recount(qc, ctx.p.id);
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
      <div className="list-toolbar">
        <FilterTabs
          label={t("state")}
          value={state}
          onChange={(v) => set("state", v === "active" ? "" : v)}
          options={[
            { value: "active", label: t("tabs.open") },
            { value: "closed", label: t("tabs.closed") },
            { value: "all", label: t("tabs.all") },
          ]}
        />
        <div className="toolbar-end">
          <div className="toolbar-acts">
            <Segmented
              label={t("view.label")}
              value={view}
              onChange={(v) => {
                keep(v);
                set("view", v);
              }}
              options={[
                { value: "list", label: t("view.list") },
                { value: "calendar", label: t("view.calendar") },
              ]}
            />
            {named && newMilestone}
          </div>
        </div>
      </div>
      <Q q={q}>
        {(all) => {
          const open = all.filter((m) => m.state === "active");
          // by their date, the last one last
          const when = (m: M) => m.due_date ?? m.updated_at.slice(0, 10);
          const closed = all.filter((m) => m.state === "closed").sort((a, b) => when(a).localeCompare(when(b)));
          if ((state === "active" ? open : state === "closed" ? closed : all).length === 0) return <Empty>{t(state === "active" ? "none_open" : "none")}</Empty>;
          // before the open ones, the one that was closed last: not always the one that was due last
          const latest = closed.reduce<M | undefined>((a, m) => (a && a.updated_at > m.updated_at ? a : m), undefined);
          const past = state === "active" ? closed.filter((m) => m === latest) : state === "closed" || whole ? closed : closed.slice(-RECENT);
          const more = closed.length - past.length;
          const earlier = more > 0 && state === "all" ? { count: more, show: () => setWhole(true) } : undefined;
          if (view === "calendar") return <Calendar ctx={ctx} list={state === "closed" ? closed : [...past, ...open]} brief={state === "active"} earlier={earlier} />;
          return (
            <Road
              ctx={ctx}
              closed={state === "closed" ? [...closed].reverse() : past}
              open={state === "closed" ? [] : open}
              earlier={state === "active" && more > 0 ? { count: closed.length, to: `?${closedOnes}` } : earlier}
              brief={state === "active"}
              onClose={close}
            />
          );
        }}
      </Q>
    </div>
  );
}

/** What is listed of a milestone on its own page, left then done: the others are in the project's lists. */
const LEFT = 50;
const DONE = 20;

export function MilestonePage({ ctx, id }: { ctx: Ctx; id: number }) {
  const { t } = useTranslation(["milestones", "common"]);
  const nav = useNavigate();
  const qc = useQueryClient();
  const toast = useToast();
  const confirm = useConfirm();
  const narrow = useOneColumn();
  const path = `/projects/${ctx.p.id}/milestones/${id}`;
  const q = useQuery({ queryKey: ["milestone", ctx.p.id, id], queryFn: () => api.get<S["MilestoneDetail"]>(path) });
  usePageTitle(q.data && t("page_title", { title: q.data.title }));
  const setState = async (state: string) => {
    try {
      await api.put(path, { state });
      recount(qc, ctx.p.id);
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
        <div className="stack">
          <DetailHead
            state={<MilestoneState m={m} />}
            title={m.title}
            words={
              ctx.p.can_push && (
                // nothing left: closing it is what the page asks for
                <button className={canClose(m) ? "btn primary" : "btn"} onClick={() => setState(m.state === "active" ? "closed" : "active")}>
                  {m.state === "active" ? <CheckCircle2 size={14} /> : <RotateCcw size={14} />}
                  {t(m.state === "active" ? "close" : "reopen")}
                </button>
              )
            }
            edit={ctx.p.can_push && { label: t("edit_named", { title: m.title }), title: t("common:actions.edit"), to: `${ctx.web}/-/milestones/${m.id}/edit` }}
            remove={ctx.p.can_push && { label: t("delete_named", { title: m.title }), title: t("common:actions.delete"), onClick: () => remove(m) }}
          />
          <div className={narrow ? "mr-layout" : "mr-layout with-panel"}>
            <div className="mr-main">
              <div className="stack" style={{ gap: 28 }}>
                {m.description && <Markdown className="mr-description markdown" html={m.description_html} />}
                {narrow && <Stands m={m} />}
                {progressOf(m).total === 0 && <Empty>{t("empty_page")}</Empty>}
                {leftOf(m) > 0 && (
                  <section className="stack" style={{ gap: 8 }} aria-label={t("left_title")}>
                    <h2 className="section-title">
                      {t("left_title")} <span className="section-count">{leftOf(m)}</span>
                    </h2>
                    <Items ctx={ctx} m={m} of="left" max={LEFT} foot={(more) => more > 0 && <Others ctx={ctx} m={m} of="left" />} />
                  </section>
                )}
                {doneOf(m) > 0 && (
                  <section className="stack" style={{ gap: 8 }} aria-label={t("done_title")}>
                    <h2 className="section-title">
                      {t("done_title")} <span className="section-count">{doneOf(m)}</span>
                    </h2>
                    <Items ctx={ctx} m={m} of="done" max={DONE} foot={(more) => more > 0 && <Others ctx={ctx} m={m} of="done" />} />
                  </section>
                )}
              </div>
            </div>
            {!narrow && <Stands m={m} />}
          </div>
        </div>
      )}
    </Q>
  );
}

/** As an issue's: open or closed. */
function MilestoneState({ m }: { m: M }) {
  const { t } = useTranslation("milestones");
  const look = issueLook(m.state === "closed" ? "closed" : "opened");
  return (
    <StateBadge tone={look.tone} icon={look.icon} className={`mr-state ${look.cls}`}>
      {t(m.state === "closed" ? "closed" : "open")}
    </StateBadge>
  );
}

/** Beside what a milestone holds: what its date asks for, how far it is, and who has what is left. */
function Stands({ m }: { m: S["MilestoneDetail"] }) {
  const { t } = useTranslation("milestones");
  const { done, total } = progressOf(m);
  const dates = datesOf(m);
  const closed = m.state === "closed";
  // a closed one without dates that holds nothing: its head says it all
  if (closed && !dates && total === 0) return null;
  return (
    <aside className="mr-aside" aria-label={t("stands")}>
      <section className="mr-facts ms-card">
        {(!closed || dates) && (
          <div>
            {!closed && <When m={m} className="big" />}
            {dates && <p className="muted small">{dates}</p>}
          </div>
        )}
        {total > 0 && (
          <div>
            <h3>{t("done_of", { count: done, total })}</h3>
            <Parts m={m} />
          </div>
        )}
        {m.holders.length > 0 && (
          <div>
            <h3>{t("who")}</h3>
            <ul className="ms-who">
              {m.holders.map((h) => (
                <li key={h.id}>
                  <Avatar name={h.name} username={h.username} />
                  <UserLink username={h.username} className="ellipsis grow">
                    {h.name}
                  </UserLink>
                  <span className="muted">{h.left}</span>
                </li>
              ))}
              {m.unassigned > 0 && (
                <li className="muted">
                  <CircleDashed size={24} aria-hidden /> <span className="grow">{t("nobody")}</span> {m.unassigned}
                </li>
              )}
            </ul>
          </div>
        )}
      </section>
    </aside>
  );
}

/** Where the rows that are not shown are: the project's own lists, of this milestone. What one's role does
 *  not show is only counted. */
function Others({ ctx, m, of }: { ctx: Ctx; m: M; of: "left" | "done" }) {
  const { t } = useTranslation("milestones");
  const left = of === "left";
  const [issues, mrs] = left ? [m.open_issues, m.open_merge_requests] : [m.closed_issues, m.merged_merge_requests];
  const on = `milestone=${encodeURIComponent(m.title)}`;
  const reads = ctx.p.can_read_code;
  const places = [
    issues > 0 && (issues > (left ? LEFT : DONE) || reads) && (
      <Link key="issues" to={`${ctx.web}/-/issues?${on}${left ? "" : "&state=closed"}`}>
        {t("see_issues", { count: issues })}
      </Link>
    ),
    mrs > 0 && reads && (
      <Link key="mrs" to={`${ctx.web}/-/merge_requests?${on}${left ? "" : "&state=merged"}`}>
        {t("see_mrs", { count: mrs })}
      </Link>
    ),
  ];
  return (
    <>
      {places}
      {mrs > 0 && !reads && <span className="muted">{t("hidden_mrs", { count: mrs })}</span>}
    </>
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
    recount(qc, ctx.p.id);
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
            {open && value && overdue(value) && <span className="error-text small">{lateBy(value)}</span>}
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
