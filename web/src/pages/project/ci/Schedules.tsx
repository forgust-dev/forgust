import { useState } from "react";
import { Link } from "react-router-dom";
import i18next from "i18next";
import { Trans, useTranslation } from "react-i18next";
import { useQueries, useQuery, useQueryClient } from "../../../api/query";
import { GitBranch, Pause, Pencil, Play, Plus, RotateCw, Trash2 } from "lucide-react";
import { api, qs, refLink, type S } from "../../../api/client";
import { ago, listed, moment, until } from "../../../words";
import { useSession } from "../../../session";
import { Empty, ErrorBox, Field, Q, ListHead, StateBadge } from "../../../components/ui";
import { Select } from "../../../components/controls";
import { useToast } from "../../../shell/toast";
import { useConfirm } from "../../../shell/dialog";
import { FormActions, FormDialog, useJustAdded } from "../../../components/FormDialog";
import type { Ctx } from "../Project";
import { RunInputs, useRunInputs } from "./RunInputs";
import { StatusIcon, statusWord } from "./Status";
import { useBranches } from "../Code";

// for what is said outside a component: read as it is said, in the language chosen then
const say = i18next.getFixedT(null, "ci");

const DAYS = ["sunday", "monday", "tuesday", "wednesday", "thursday", "friday", "saturday"] as const;
const pad = (n: number) => String(n).padStart(2, "0");
/** A day of the month: "1st", "2nd"; "1er", "2". */
const ordinal = (n: number) => say(`nth.${n === 1 ? "first" : n % 10 === 1 && n !== 11 ? "st" : n % 10 === 2 && n !== 12 ? "nd" : n % 10 === 3 && n !== 13 ? "rd" : "th"}`, { n });

/** A cron line in words ("Every weekday at 03:00"), for the usual ones; null for the rest. */
export function cadence(cron: string): string | null {
  const f = cron.trim().split(/\s+/);
  if (f.length !== 5 || f[3] !== "*") return null;
  const [mi, ho, dom, , dow] = f;
  const num = (x: string) => (/^\d+$/.test(x) ? Number(x) : null);
  const m = num(mi);
  const h = num(ho);
  const anyDay = dom === "*" && dow === "*";
  if (anyDay && ho === "*" && /^\*\/\d+$/.test(mi)) return say("cadence.minutes", { n: mi.slice(2) });
  if (anyDay && ho === "*" && m != null) return m === 0 ? say("cadence.hour") : say("cadence.hour_at", { minute: pad(m) });
  if (anyDay && m != null && /^\*\/\d+$/.test(ho)) return m ? say("cadence.hours_at", { n: ho.slice(2), minute: pad(m) }) : say("cadence.hours", { n: ho.slice(2) });
  if (m == null || h == null || h > 23 || m > 59) return null;
  const time = `${pad(h)}:${pad(m)}`;
  if (anyDay) return say("cadence.day", { time });
  if (dom === "*" && dow === "1-5") return say("cadence.weekday", { time });
  if (dom === "*" && /^[0-7](,[0-7])*$/.test(dow)) {
    const days = [...new Set(dow.split(",").map((d) => Number(d) % 7))].sort();
    return days.length === 1 ? say("cadence.week", { day: say(`day.${DAYS[days[0]]}`), time }) : say("cadence.days", { days: listed(days.map((d) => say(`days.${DAYS[d]}`))), time });
  }
  const d = num(dom);
  if (dow === "*" && d != null && d >= 1 && d <= 31) return say("cadence.month", { day: ordinal(d), time });
  return null;
}

/** How often, as the form asks it; a cron it cannot say is "custom" and kept as written. */
type Repeat = "hour" | "day" | "weekday" | "week" | "month" | "custom";
type When = { repeat: Exclude<Repeat, "custom">; minute: number; hour: number; weekday: number; monthday: number };

const REPEATS = [
  { value: "hour", label: "cadence.hour" },
  { value: "day", label: "when.day" },
  { value: "weekday", label: "when.weekday" },
  { value: "week", label: "when.week" },
  { value: "month", label: "when.month" },
  { value: "custom", label: "when.custom" },
] as const satisfies { value: Repeat; label: string }[];
const DEFAULT_WHEN: When = { repeat: "day", minute: 0, hour: 3, weekday: 1, monthday: 1 };

/** The form's reading of a cron line, or null when the form cannot say it. */
function whenOf(cron: string): When | null {
  const f = cron.trim().split(/\s+/);
  if (f.length !== 5 || f[3] !== "*") return null;
  const [mi, ho, dom, , dow] = f;
  const num = (x: string, max: number) => (/^\d+$/.test(x) && Number(x) <= max ? Number(x) : null);
  const minute = num(mi, 59);
  if (minute == null) return null;
  if (ho === "*" && dom === "*" && dow === "*") return { ...DEFAULT_WHEN, repeat: "hour", minute };
  const hour = num(ho, 23);
  if (hour == null) return null;
  const at = { ...DEFAULT_WHEN, minute, hour };
  if (dom === "*" && dow === "*") return { ...at, repeat: "day" };
  if (dom === "*" && dow === "1-5") return { ...at, repeat: "weekday" };
  const wd = num(dow, 7);
  if (dom === "*" && wd != null) return { ...at, repeat: "week", weekday: wd % 7 };
  const md = num(dom, 31);
  if (dow === "*" && md != null && md >= 1) return { ...at, repeat: "month", monthday: md };
  return null;
}

function cronOf(w: When): string {
  if (w.repeat === "hour") return `${w.minute} * * * *`;
  const at = `${w.minute} ${w.hour}`;
  if (w.repeat === "day") return `${at} * * *`;
  if (w.repeat === "weekday") return `${at} * * 1-5`;
  if (w.repeat === "week") return `${at} * * ${w.weekday}`;
  return `${at} ${w.monthday} * *`;
}

function zones(): string[] {
  try {
    const list = (Intl as unknown as { supportedValuesOf(k: string): string[] }).supportedValuesOf("timeZone");
    // Chrome's list leaves out UTC itself
    return list.includes("UTC") ? list : ["UTC", ...list];
  } catch {
    return ["UTC"];
  }
}

const HOURS = Array.from({ length: 24 }, (_, h) => ({ value: String(h), label: pad(h) }));
/** Every 5 minutes, and the one a schedule already has if it falls between. */
const minutes = (current: number) =>
  [...new Set([...Array.from({ length: 12 }, (_, i) => i * 5), current])].sort((a, b) => a - b).map((m) => ({ value: String(m), label: pad(m) }));
const capital = (s: string) => s.charAt(0).toUpperCase() + s.slice(1);
const weekdays = () => [1, 2, 3, 4, 5, 6, 0].map((d) => ({ value: String(d), label: capital(say(`day.${DAYS[d]}`)) }));
const monthdays = () => Array.from({ length: 31 }, (_, i) => ({ value: String(i + 1), label: ordinal(i + 1) }));

/** How many of a schedule's latest runs its row shows. */
const RUNS = 10;

/** What a schedule runs, of its request. */
type Runs = Pick<S["ScheduleBody"], "workflow" | "variables">;

type Form = {
  /** when it was opened: each opening is a form of its own, one still closing too */
  opened: number;
  id?: number;
  /** who its pipelines run as today (an existing schedule) */
  owner?: string | null;
  description: string;
  ref: string;
  cron: string;
  cron_timezone: string;
  /** an existing schedule keeps its own: editing a paused one leaves it paused */
  active: boolean;
  /** what it runs, as saved: a new one has none */
  runs?: { workflow?: string | null; variables: { key: string; value: string }[] };
  custom: boolean;
};

/** When it runs, asked as a sentence: "every weekday, at 03:00"; a cron line only if wanted. */
function WhenFields({ form, setForm }: { form: Form; setForm: (f: Form) => void }) {
  const { t } = useTranslation("ci");
  const when = whenOf(form.cron) ?? DEFAULT_WHEN;
  const set = (patch: Partial<When>) => setForm({ ...form, cron: cronOf({ ...when, ...patch }), custom: false });
  const repeat: Repeat = form.custom ? "custom" : when.repeat;
  const words = cadence(form.cron);
  return (
    <div className="stack" style={{ gap: 8 }}>
      <div className="sched-when">
        <Field label={t("when.repeat")}>
          <Select
            value={repeat}
            onChange={(v) => (v === "custom" ? setForm({ ...form, custom: true }) : set({ repeat: v as When["repeat"] }))}
            options={REPEATS.map((r) => ({ value: r.value, label: t(r.label) }))}
          />
        </Field>
        {repeat === "week" && (
          <Field label={t("when.on")}>
            <Select value={String(when.weekday)} onChange={(v) => set({ weekday: Number(v) })} options={weekdays()} />
          </Field>
        )}
        {repeat === "month" && (
          <Field label={t("when.on_the")}>
            <Select value={String(when.monthday)} onChange={(v) => set({ monthday: Number(v) })} options={monthdays()} />
          </Field>
        )}
        {repeat === "hour" && (
          <Field label={t("when.at_minute")}>
            <Select value={String(when.minute)} onChange={(v) => set({ minute: Number(v) })} options={minutes(when.minute)} />
          </Field>
        )}
        {repeat !== "hour" && repeat !== "custom" && (
          <>
            <Field label={t("when.hour")}>
              <Select value={String(when.hour)} onChange={(v) => set({ hour: Number(v) })} options={HOURS} />
            </Field>
            <Field label={t("when.minute")}>
              <Select value={String(when.minute)} onChange={(v) => set({ minute: Number(v) })} options={minutes(when.minute)} />
            </Field>
          </>
        )}
        {repeat === "custom" && (
          <Field label={t("when.cron")} hint={t("when.cron_hint")}>
            <input className="mono" value={form.cron} onChange={(e) => setForm({ ...form, cron: e.target.value })} placeholder="0 3 * * 1-5" />
          </Field>
        )}
        <Field label={t("when.zone")}>
          <Select value={form.cron_timezone} onChange={(v) => setForm({ ...form, cron_timezone: v })} options={zones().map((z) => ({ value: z, label: z }))} />
        </Field>
      </div>
      <p className="sched-summary">
        {words ? (
          <Trans t={t} i18nKey="when.runs" values={{ when: words.charAt(0).toLowerCase() + words.slice(1), zone: form.cron_timezone }} components={{ strong: <strong /> }} />
        ) : (
          t("when.runs_cron", { zone: form.cron_timezone })
        )}
      </p>
    </div>
  );
}

/** A schedule's form: what it is called, when it runs, and what. */
function ScheduleForm({ ctx, form, setForm, error, onSave, onCancel }: { ctx: Ctx; form: Form; setForm: (f: Form) => void; error: unknown; onSave: (runs: Runs) => void; onCancel: () => void }) {
  const { t } = useTranslation(["ci", "common"]);
  const { user } = useSession();
  const branches = useBranches(ctx);
  const run = useRunInputs(ctx, form.ref, form.runs, true);
  const theirs = form.owner && form.owner !== user?.username;
  return (
    <form
      className="stack"
      onSubmit={(e) => {
        e.preventDefault();
        onSave(run.sent());
      }}
    >
      <ErrorBox error={error} />
      <Field label={t("name")} hint={t("schedules.name_hint")}>
        <input value={form.description} onChange={(e) => setForm({ ...form, description: e.target.value })} placeholder={t("schedules.name_example")} />
      </Field>
      <WhenFields form={form} setForm={setForm} />
      <Field label={t("schedules.branch")}>
        <Select value={form.ref} onChange={(v) => setForm({ ...form, ref: v })} options={(branches.data ?? []).map((b) => ({ value: b.name, label: b.name }))} />
      </Field>
      <RunInputs run={run} hint={t("schedules.variables_hint")} />
      <p className="small muted" style={{ margin: 0 }}>
        {theirs ? t("schedules.takes_over_form", { name: form.owner }) : t("runs_as_you")}
      </p>
      {/* a paused one is saved whatever its branch has: it runs nothing */}
      <FormActions label={form.id ? t("common:actions.save") : t("schedules.submit")} disabled={form.active ? !run.ready : run.unchosen} onCancel={onCancel} />
    </form>
  );
}

/** A schedule, said in words: how often, on which branch, when next, and how it went lately. */
function ScheduleRow({
  ctx,
  s,
  runs,
  onPlay,
  onToggle,
  onEdit,
  onRemove,
  fresh = "",
}: {
  ctx: Ctx;
  s: S["ScheduleDto"];
  /** " just-added" when it was just added or saved */
  fresh?: string;
  runs: S["PipelineSummary"][];
  onPlay: () => void;
  onToggle: () => void;
  onEdit: () => void;
  onRemove: () => void;
}) {
  const { t } = useTranslation(["ci", "common"]);
  const words = cadence(s.cron);
  // without a name, it is called by when it runs: the sentence then does not say it twice
  const name = s.description || words || t("schedules.custom_name");
  const said = words != null && !!s.description;
  return (
    <article className={`sched-row${s.active ? "" : " paused"}${fresh}`} aria-label={t("schedules.label", { name })}>
      <div className="sched-main">
        <div className="sched-name-line">
          <h2 className="sched-name ellipsis">{name}</h2>
          {!s.active && (
            <StateBadge tone="neutral" icon={Pause}>
              {t("schedules.paused")}
            </StateBadge>
          )}
        </div>
        <p
          className="sched-sentence"
          title={`cron: ${s.cron}`} // not words: a cron line
        >
          {words == null ? (
            <span>
              <Trans t={t} i18nKey="schedules.custom" components={{ code: <code>{s.cron}</code> }} />
            </span>
          ) : (
            said && <span>{words}</span>
          )}
          <span className="faint">{words == null || said ? `(${s.cron_timezone})` : t("schedules.zone", { zone: s.cron_timezone })}</span>
          <span>{t("schedules.on")}</span>
          <Link className="ref-chip small" to={refLink(ctx.web, "tree", s.ref)}>
            <GitBranch size={11} /> {s.ref}
          </Link>
        </p>
        <div className="row-meta">
          {s.active ? (
            s.next_run_at ? (
              <span title={moment(s.next_run_at)}>{t("schedules.next", { when: until(s.next_run_at) })}</span>
            ) : (
              <span>{t("schedules.not_planned")}</span>
            )
          ) : (
            <span>{t("schedules.paused_hint")}</span>
          )}
          <span>{s.owner_username != null ? t("schedules.runs_as", { name: s.owner_username }) : t("schedules.runs_as_nobody")}</span>
          {s.workflow && (
            <span>
              <Trans t={t} i18nKey="schedules.runs" components={{ a: <Link to={refLink(ctx.web, "blob", s.ref, s.workflow)}>{s.workflow}</Link> }} />
            </span>
          )}
          {s.workflow_file && (
            <span>
              <Trans t={t} i18nKey="schedules.from" components={{ a: <Link to={refLink(ctx.web, "blob", s.ref, s.workflow_file)}>{s.workflow_file}</Link> }} />
            </span>
          )}
          {runs.length > 0 && (
            <span>
              {t("schedules.last_runs")}{" "}
              <span className="sched-dots">
                {runs.map((p) => (
                  <Link key={p.id} to={`${ctx.web}/-/pipelines/${p.iid}`} className={`st-${p.status}`} title={`#${p.iid} ${statusWord(p.status).toLowerCase()} · ${ago(p.created_at)}`}>
                    <StatusIcon status={p.status} size={15} />
                  </Link>
                ))}
              </span>
            </span>
          )}
        </div>
      </div>
      <div className="sched-actions">
        <button className="btn small" onClick={onPlay}>
          <Play size={13} /> {t("run_now")}
        </button>
        {/* a workflow file's: changed in that file only */}
        {!s.workflow_file && (
          <>
            <button className="btn small" onClick={onToggle}>
              {s.active ? <Pause size={13} /> : <RotateCw size={13} />} {t(s.active ? "pause" : "resume")}
            </button>
            <button className="icon-btn" aria-label={t("schedules.edit_label")} title={t("common:actions.edit")} onClick={onEdit}>
              <Pencil size={15} />
            </button>
            <button className="icon-btn" aria-label={t("schedules.delete")} title={t("common:actions.delete")} onClick={onRemove}>
              <Trash2 size={15} />
            </button>
          </>
        )}
      </div>
    </article>
  );
}

export function Schedules({ ctx }: { ctx: Ctx }) {
  const { t } = useTranslation(["ci", "common"]);
  const qc = useQueryClient();
  const toast = useToast();
  const confirm = useConfirm();
  const { user } = useSession();
  const base = `/projects/${ctx.p.id}/pipeline_schedules`;
  const q = useQuery({ queryKey: ["schedules", ctx.p.id], queryFn: () => api.get<S["ScheduleDto"][]>(base) });
  useBranches(ctx, { later: true });
  const [form, setForm] = useState<Form | null>(null);
  const [error, setError] = useState<unknown>(null);
  const fresh = useJustAdded();
  const close = () => {
    setForm(null);
    setError(null);
  };
  // a browser without a configured zone reports one the server does not know
  // (Etc/Unknown in containers): offer UTC then
  const browserTz = Intl.DateTimeFormat().resolvedOptions().timeZone;
  const tz = browserTz && zones().includes(browserTz) ? browserTz : "UTC";
  const save = async (runs: Runs) => {
    if (!form) return;
    setError(null);
    try {
      const body = { description: form.description, ref: form.ref, cron: form.cron.trim(), cron_timezone: form.cron_timezone, active: form.active, ...runs };
      if (form.id) await api.put(`${base}/${form.id}`, body);
      const id = form.id ?? (await api.post<S["ScheduleDto"]>(base, body)).id;
      fresh.mark(id);
      toast.ok(t("schedules.saved"));
      close();
      qc.invalidateQueries({ queryKey: ["schedules", ctx.p.id] });
    } catch (err) {
      setError(err);
    }
  };
  const play = async (id: number) => {
    try {
      const r = await api.post<{ pipeline_iid?: number }>(`${base}/${id}/play`);
      toast.ok(r.pipeline_iid ? t("schedules.started", { iid: r.pipeline_iid }) : t("schedules.nothing"));
      qc.invalidateQueries({ queryKey: ["schedules", ctx.p.id] });
    } catch (e) {
      toast.error(e);
    }
  };
  // saving a schedule makes you its owner (its pipelines run as you): said first when it is someone else's
  const toggle = async (s: S["ScheduleDto"]) => {
    const theirs = s.owner_username && s.owner_username !== user?.username;
    if (
      theirs &&
      !(await confirm({
        title: s.description ? t(s.active ? "schedules.pause_named" : "schedules.resume_named", { name: s.description }) : t(s.active ? "schedules.pause_this" : "schedules.resume_this"),
        body: t("schedules.takes_over", { name: s.owner_username }),
        action: t(s.active ? "schedules.pause" : "schedules.resume"),
      }))
    )
      return;
    try {
      await api.put(`${base}/${s.id}`, { description: s.description, ref: s.ref, cron: s.cron, cron_timezone: s.cron_timezone, active: !s.active, variables: s.variables, workflow: s.workflow });
      toast.ok(t(s.active ? "schedules.was_paused" : "schedules.was_resumed"));
      qc.invalidateQueries({ queryKey: ["schedules", ctx.p.id] });
    } catch (e) {
      toast.error(e);
    }
  };
  // each schedule's latest runs: the pipelines it started, however busy its branch
  const ids = (q.data ?? []).map((s) => s.id);
  const recent = useQueries({
    queries: ids.map((id) => ({
      queryKey: ["pipelines", ctx.p.id, "schedule-runs", id],
      queryFn: () => api.get<S["PipelineSummary"][]>(`/projects/${ctx.p.id}/pipelines${qs({ schedule_id: id, per_page: RUNS })}`),
      staleTime: 30_000,
    })),
  });
  const runsOf = (s: S["ScheduleDto"]) => [...(recent[ids.indexOf(s.id)]?.data ?? [])].reverse();
  const remove = async (id: number) => {
    const name = q.data?.find((s) => s.id === id)?.description;
    const title = name ? t("schedules.delete_named", { name }) : t("schedules.delete_this");
    if (!(await confirm({ title, body: t("schedules.delete_body"), action: t("schedules.delete"), danger: true }))) return;
    try {
      await api.del(`${base}/${id}`);
      qc.invalidateQueries({ queryKey: ["schedules", ctx.p.id] });
    } catch (e) {
      toast.error(e);
    }
  };
  const edit = (s: S["ScheduleDto"]) =>
    setForm({
      opened: Date.now(),
      id: s.id,
      owner: s.owner_username,
      description: s.description,
      ref: s.ref,
      cron: s.cron,
      cron_timezone: s.cron_timezone,
      active: s.active,
      runs: { workflow: s.workflow, variables: s.variables },
      custom: whenOf(s.cron) == null,
    });

  return (
    <div className="stack list-page">
      <ListHead title={t("schedules.title")} sub={t("schedules.sub")}>
        <button
          className="btn primary"
          onClick={() => setForm({ opened: Date.now(), description: "", ref: ctx.p.default_branch ?? "main", cron: cronOf(DEFAULT_WHEN), cron_timezone: tz, active: true, custom: false })}
        >
          <Plus size={14} /> {t("schedules.add")}
        </button>
      </ListHead>
      <FormDialog open={form != null} onClose={close} title={t(form?.id ? "schedules.edit" : "schedules.add")}>
        {form && <ScheduleForm key={form.opened} ctx={ctx} form={form} setForm={setForm} error={error} onSave={save} onCancel={close} />}
      </FormDialog>
      <Q q={q}>
        {(list) =>
          list.length === 0 ? (
            <Empty>{t("schedules.empty")}</Empty>
          ) : (
            <div className="sched-list">
              {list.map((s) => (
                <ScheduleRow key={s.id} ctx={ctx} s={s} runs={runsOf(s)} onPlay={() => play(s.id)} onToggle={() => toggle(s)} onEdit={() => edit(s)} onRemove={() => remove(s.id)} fresh={fresh.fresh(s.id)} />
              ))}
            </div>
          )
        }
      </Q>
    </div>
  );
}
