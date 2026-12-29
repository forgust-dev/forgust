import { useState } from "react";
import { Link } from "react-router-dom";
import i18next from "i18next";
import { Trans, useTranslation } from "react-i18next";
import { keepPreviousData, useQuery, useQueryClient } from "../../../api/query";
import { CalendarClock, ChevronRight, GitBranch, Pause, Pencil, Play, Plus, RotateCw, Trash2 } from "lucide-react";
import { api, ApiError, qs, refLink, serverNow, type S } from "../../../api/client";
import { clock, dayName, inLocale, listed, moment, nextTime, until } from "../../../words";
import { useSession } from "../../../session";
import { ErrorBox, Field, Q, ListHead, Spinner, StateBadge } from "../../../components/ui";
import { RowActions, Select, type MenuItem } from "../../../components/controls";
import { useToast } from "../../../shell/toast";
import { useConfirm } from "../../../shell/dialog";
import { FormActions, FormDialog, useJustAdded } from "../../../components/FormDialog";
import type { Ctx } from "../Project";
import { manualQuery, RunInputs, useRunInputs } from "./RunInputs";
import { StatusIcon, statusWord, useMinute } from "./Status";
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
  if (anyDay && ho === "*" && (mi === "*" || mi === "*/1")) return say("cadence.minute");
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

/** The zones to choose from, `chosen` among them: a browser's list may leave out UTC, or the zone it is in. */
function zones(chosen: string): string[] {
  let list: string[] = [];
  try {
    list = (Intl as unknown as { supportedValuesOf(k: string): string[] }).supportedValuesOf("timeZone");
  } catch {
    // an older browser: these two
  }
  return [...new Set(["UTC", chosen])].filter((z) => !list.includes(z)).concat(list);
}

/** A zone by one name: "Etc/UTC" is "UTC". */
const zoneName = (zone: string) => {
  try {
    return new Intl.DateTimeFormat("en", { timeZone: zone }).resolvedOptions().timeZone;
  } catch {
    return zone;
  }
};

const HOURS = Array.from({ length: 24 }, (_, h) => ({ value: String(h), label: pad(h) }));
/** Every 5 minutes, and the one a schedule already has if it falls between. */
const minutes = (current: number) =>
  [...new Set([...Array.from({ length: 12 }, (_, i) => i * 5), current])].sort((a, b) => a - b).map((m) => ({ value: String(m), label: pad(m) }));
const capital = (s: string) => s.charAt(0).toUpperCase() + s.slice(1);
const weekdays = () => [1, 2, 3, 4, 5, 6, 0].map((d) => ({ value: String(d), label: capital(say(`day.${DAYS[d]}`)) }));
const monthdays = () => Array.from({ length: 31 }, (_, i) => ({ value: String(i + 1), label: ordinal(i + 1) }));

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
          <Select value={form.cron_timezone} onChange={(v) => setForm({ ...form, cron_timezone: v })} options={zones(form.cron_timezone).map((z) => ({ value: z, label: z }))} />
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

/** A schedule as this page asks for it: with the days around today. */
type Listed = S["ScheduleDto"] & { weeks: S["ScheduleWeeks"] };
type Day = S["ScheduleDay"];

/** Where today is among a schedule's days: 7 before it, 6 after. */
const TODAY = 7;

/** A day the server names (`2026-12-28`), by its place in the calendar. */
const dateOf = (day: string) => {
  const [y, m, d] = day.split("-").map(Number);
  return new Date(y, m - 1, d);
};
const dayWords = (at: Date) => inLocale(at, { weekday: "short", day: "numeric", month: "short" });

/** How many, in a mark as wide as two figures. */
const many = (n: number) => (n > 99 ? "99+" : n);

/** What a day holds for a schedule: how its run went, into its pipeline (several: how many, in the tone of the
 *  last one, amber when an earlier one failed), else a ring for what is planned, else a dot. */
function DayMark({ ctx, d, today }: { ctx: Ctx; d: Day; today: boolean }) {
  const { t } = useTranslation(["ci", "common"]);
  const day = today ? capital(dayName(Date.now())) : dayWords(dateOf(d.date));
  const at = (moment: string) => t("common:weekday_time", { day, time: clock(moment) });
  const planned = d.planned > 1 ? t(d.planned > 99 ? "schedules.planned_most" : "schedules.planned_many", { day, count: d.planned }) : d.next_at ? t("schedules.planned", { when: at(d.next_at) }) : "";
  if (!d.last) {
    if (!planned) return <i className="sched-none" />;
    return (
      <span className="sched-planned" role="img" title={planned} aria-label={planned}>
        {d.planned > 1 && many(d.planned)}
      </span>
    );
  }
  const { status, pipeline_iid, ran_at } = d.last;
  const ran = d.runs > 1 ? t(d.failed > 0 ? "schedules.ran_failed" : "schedules.ran_many", { day, count: d.runs, failed: d.failed }) : t("schedules.ran", { when: at(ran_at), status: statusWord(status) });
  const says = planned ? `${ran}\n${planned}` : ran;
  const tone = status === "success" && d.failed > 0 ? "warn" : status;
  return (
    <Link to={`${ctx.web}/-/pipelines/${pipeline_iid}`} title={says} aria-label={says}>
      {d.runs > 1 ? <span className={`sched-count st-${tone}`}>{many(d.runs)}</span> : <StatusIcon status={status} size={18} />}
    </Link>
  );
}

/** A schedule: when it runs, in words; its last week and its next, a day a column; when next. */
function ScheduleRow({
  ctx,
  s,
  now,
  tz,
  onPlay,
  onToggle,
  onEdit,
  onRemove,
  fresh = "",
}: {
  ctx: Ctx;
  s: Listed;
  now: number;
  /** the reader's time zone, which the days are in */
  tz: string;
  /** " just-added" when it was just added or saved */
  fresh?: string;
  onPlay: () => void;
  onToggle: () => void;
  onEdit: () => void;
  onRemove: () => void;
}) {
  const { t } = useTranslation(["ci", "common"]);
  const { days, last, failing, ref_gone } = s.weeks;
  const words = cadence(s.cron);
  // without a name, it is called by when it runs: the sentence then does not say it twice
  const name = s.description || words || t("schedules.custom_name");
  const next = s.active && !ref_gone ? s.next_run_at : null;
  // one that runs seldom: its days say nothing of how it went
  const before = last && !days.some((d) => d.last) ? last : null;
  const file = s.workflow_file ?? s.workflow;
  const actions: MenuItem[] = [];
  if (!ref_gone) actions.push({ label: t("run_now"), icon: <Play size={14} />, onSelect: onPlay });
  // a workflow file's: changed in that file only
  if (!s.workflow_file)
    actions.push(
      // resumed, it would start nothing: another branch first
      ...(ref_gone && !s.active ? [] : [{ label: t(s.active ? "pause" : "resume"), icon: s.active ? <Pause size={14} /> : <RotateCw size={14} />, onSelect: onToggle }]),
      { label: t("common:actions.edit"), icon: <Pencil size={14} />, onSelect: onEdit },
      "separator",
      { label: t("common:actions.delete"), icon: <Trash2 size={14} />, onSelect: onRemove, danger: true },
    );
  return (
    <article className={`sched-row${s.active ? "" : " paused"}${fresh}`} aria-label={t("schedules.label", { name })}>
      <div className="sched-main">
        <div className="sched-name-line">
          <h2 className="sched-name">{name}</h2>
          {!s.active && (
            <StateBadge tone="neutral" icon={Pause}>
              {t("schedules.paused")}
            </StateBadge>
          )}
        </div>
        <div
          className="row-meta"
          title={`cron: ${s.cron}\n${s.owner_username ? t("schedules.runs_as", { name: s.owner_username }) : t("schedules.runs_as_nobody")}`} // not words: a cron line
        >
          {words == null ? (
            <span>
              <Trans t={t} i18nKey="schedules.custom" components={{ code: <code>{s.cron}</code> }} />
            </span>
          ) : (
            s.description && <span>{words}</span>
          )}
          {zoneName(s.cron_timezone) !== zoneName(tz) && <span>{t("schedules.zone", { zone: s.cron_timezone })}</span>}
          {ref_gone ? (
            <span className="ref-chip small">
              <GitBranch size={11} /> {s.ref}
            </span>
          ) : (
            <Link className="ref-chip small" to={refLink(ctx.web, "tree", s.ref)}>
              <GitBranch size={11} /> {s.ref}
            </Link>
          )}
          {file && (
            <span title={file}>
              <Trans t={t} i18nKey={s.workflow_file ? "schedules.from" : "schedules.runs"} components={{ a: <Link to={refLink(ctx.web, "blob", s.ref, file)}>{file.split("/").at(-1)}</Link> }} />
            </span>
          )}
          {before && (
            <Link className="sched-before" to={`${ctx.web}/-/pipelines/${before.pipeline_iid}`}>
              <StatusIcon status={before.status} size={14} /> {t("schedules.last_run", { when: dayName(Date.parse(before.ran_at), now) })}
            </Link>
          )}
        </div>
        {s.active && ref_gone && <p className="sched-wrong">{t("schedules.ref_gone", { ref: s.ref })}</p>}
        {s.active && !ref_gone && failing && (
          <p className="sched-wrong">
            <Trans
              t={t}
              i18nKey="schedules.failing"
              count={failing.times}
              components={{ a: <Link to={failing.job_id != null ? `${ctx.web}/-/jobs/${failing.job_id}` : `${ctx.web}/-/pipelines/${failing.pipeline_iid}`}>{failing.job ?? `#${failing.pipeline_iid}`}</Link> }}
            />
            {failing.more > 0 && <span title={t("schedules.failing_more", { count: failing.more })}> +{failing.more}</span>}
          </p>
        )}
        {s.owner_username == null && <p className="sched-wrong care">{s.workflow_file ? t("schedules.owner_gone", { ref: s.ref }) : t("schedules.owner_gone_edit")}</p>}
      </div>
      <ul className="sched-days" aria-label={t("schedules.days")}>
        {days.map((d, i) => (
          <li key={d.date} className={i === TODAY ? "today" : undefined} aria-hidden={(!d.last && !d.planned) || undefined}>
            <DayMark ctx={ctx} d={d} today={i === TODAY} />
          </li>
        ))}
      </ul>
      <div className="sched-next" title={next ? moment(next) : undefined}>
        {next ? (
          <>
            <strong>{capital(nextTime(Date.parse(next), now))}</strong>
            <span>{until(next)}</span>
          </>
        ) : (
          <span>{t("schedules.not_planned")}</span>
        )}
      </div>
      {actions.length > 0 && <RowActions name={name} items={actions} />}
    </article>
  );
}

/** The days of the rows under it, a column each. */
function DaysHead({ days }: { days: Day[] }) {
  const { t } = useTranslation("ci");
  return (
    <div className="sched-head" aria-hidden>
      <div className="sched-days">
        {days.map((d, i) => (
          <span key={d.date} className={i === TODAY ? "today" : undefined}>
            {i === TODAY ? (
              t("schedules.today")
            ) : (
              <>
                <span className="wide">{inLocale(dateOf(d.date), { weekday: "short" })}</span>
                <span className="letter">{inLocale(dateOf(d.date), { weekday: "narrow" })}</span>
              </>
            )}
            <b>{dateOf(d.date).getDate()}</b>
          </span>
        ))}
      </div>
    </div>
  );
}

/** The times to start from, for a project with no schedule yet. */
const PRESETS = [
  { id: "night", when: DEFAULT_WHEN },
  { id: "monday", when: { ...DEFAULT_WHEN, repeat: "week", hour: 6 } },
  { id: "month", when: { ...DEFAULT_WHEN, repeat: "month", hour: 8 } },
] as const satisfies { id: string; when: When }[];

/** None yet: a few times to start from, each the form filled. Where no workflow of the default branch runs by
 *  hand, a schedule would have nothing to start: that, and how to have one. Whoever may not run pipelines on that
 *  branch is told so, in place of what the server would refuse. */
function FirstSchedule({ ctx, onPick }: { ctx: Ctx; onPick: (when: When) => void }) {
  const { t } = useTranslation("ci");
  const branch = ctx.p.default_branch ?? "main";
  const manual = useQuery({ ...manualQuery(ctx.p.id, branch), retry: false });
  if (manual.isPending) return <Spinner />;
  // refused for another reason than a branch that is not there yet, it says nothing of what the branch has
  const none = manual.data ? !manual.data.length : manual.error instanceof ApiError && manual.error.status === 404;
  const refused = manual.data?.some((w) => !w.can_run);
  return (
    <div className="card sched-first">
      <CalendarClock size={26} aria-hidden />
      <h2>{t("schedules.none")}</h2>
      <p>
        {none || refused ? (
          <Trans t={t} i18nKey={none ? "schedules.none_manual" : "schedules.none_refused"} values={{ branch }} components={{ code: <code /> }} />
        ) : (
          t("schedules.none_body")
        )}
      </p>
      {!none && !refused && (
        <>
          <div className="sched-presets">
            {PRESETS.map(({ id, when }) => (
              <button key={id} type="button" onClick={() => onPick(when)}>
                <strong>{t(`schedules.preset.${id}`)}</strong>
                <span>{t(`schedules.preset.${id}_when`, { day: ordinal(when.monthday), time: `${pad(when.hour)}:${pad(when.minute)}` })}</span>
                <span className="muted small">{t(`schedules.preset.${id}_for`, { branch })}</span>
                <ChevronRight size={16} aria-hidden />
              </button>
            ))}
          </div>
          <button className="btn" onClick={() => onPick(DEFAULT_WHEN)}>
            <Plus size={14} /> {t("schedules.preset.other")}
          </button>
        </>
      )}
    </div>
  );
}

export function Schedules({ ctx }: { ctx: Ctx }) {
  const { t } = useTranslation(["ci", "common"]);
  const qc = useQueryClient();
  const toast = useToast();
  const confirm = useConfirm();
  const { user } = useSession();
  const base = `/projects/${ctx.p.id}/pipeline_schedules`;
  const now = useMinute();
  const read = async (tz: string) => ({ tz, list: await api.get<Listed[]>(`${base}${qs({ tz })}`) });
  const q = useQuery({
    // with the pipelines, which are read again as one starts or ends; and past midnight, by the clock of the server,
    // which says the days
    queryKey: ["pipelines", ctx.p.id, "schedules", new Date(serverNow()).toDateString()],
    // a browser without a configured zone reports one the server does not know (Etc/Unknown in containers)
    queryFn: () =>
      read(Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC").catch((e) => {
        if (e instanceof ApiError && e.status === 400) return read("UTC");
        throw e;
      }),
    placeholderData: keepPreviousData,
  });
  const again = () => qc.invalidateQueries({ queryKey: ["pipelines", ctx.p.id, "schedules"] });
  useBranches(ctx, { later: true });
  const [form, setForm] = useState<Form | null>(null);
  const [error, setError] = useState<unknown>(null);
  const fresh = useJustAdded();
  const close = () => {
    setForm(null);
    setError(null);
  };
  const add = (when: When) =>
    setForm({ opened: Date.now(), description: "", ref: ctx.p.default_branch ?? "main", cron: cronOf(when), cron_timezone: q.data?.tz ?? "UTC", active: true, custom: false });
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
      again();
    } catch (err) {
      setError(err);
    }
  };
  const play = async (id: number) => {
    try {
      const r = await api.post<{ pipeline_iid?: number }>(`${base}/${id}/play`);
      toast.ok(r.pipeline_iid ? t("schedules.started", { iid: r.pipeline_iid }) : t("schedules.nothing"));
      again();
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
      again();
    } catch (e) {
      toast.error(e);
    }
  };
  const remove = async (id: number) => {
    const name = q.data?.list.find((s) => s.id === id)?.description;
    const title = name ? t("schedules.delete_named", { name }) : t("schedules.delete_this");
    if (!(await confirm({ title, body: t("schedules.delete_body"), action: t("schedules.delete"), danger: true }))) return;
    try {
      await api.del(`${base}/${id}`);
      again();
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
        <button className="btn primary" onClick={() => add(DEFAULT_WHEN)}>
          <Plus size={14} /> {t("schedules.add")}
        </button>
      </ListHead>
      <FormDialog open={form != null} onClose={close} title={t(form?.id ? "schedules.edit" : "schedules.add")}>
        {form && <ScheduleForm key={form.opened} ctx={ctx} form={form} setForm={setForm} error={error} onSave={save} onCancel={close} />}
      </FormDialog>
      <Q q={q}>
        {({ tz, list }) =>
          list.length === 0 ? (
            <FirstSchedule ctx={ctx} onPick={add} />
          ) : (
            <div className="sched-list">
              <DaysHead days={list[0].weeks.days} />
              {list.map((s) => (
                <ScheduleRow key={s.id} ctx={ctx} s={s} now={now} tz={tz} onPlay={() => play(s.id)} onToggle={() => toggle(s)} onEdit={() => edit(s)} onRemove={() => remove(s.id)} fresh={fresh.fresh(s.id)} />
              ))}
            </div>
          )
        }
      </Q>
    </div>
  );
}
