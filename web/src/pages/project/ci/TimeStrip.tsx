import i18next, { type TFunction } from "i18next";
import { Trans, useTranslation } from "react-i18next";
import type { S } from "../../../api/client";
import type { LogLine, Parsed } from "./log";
import { PHASE, phaseLabel } from "./phases";
import { Lasted, duration, isActive, useNow } from "./Status";

// for what is said outside a component: read as it is said, in the language chosen then
const say = i18next.getFixedT(null, "ci");

/** Where a job's time goes: it waits for a runner, gets ready, runs its steps, keeps what they made. */
type Group = "wait" | "setup" | "step" | "after";

export type Part = {
  key: string;
  group: Group;
  kind: string;
  label: string;
  /** Its name is a command, not words someone wrote. */
  command: boolean;
  /** How long it took; counted from `since` while it is the one going on. */
  secs: number;
  since?: string;
  failed: boolean;
  /** Its section of the log. */
  section?: string;
};

/** Seconds as a person says them: one decimal under ten, whole after, and while they count up. */
const took = (s: number, counting = false) => (s < 9.95 && !counting ? `${Number(s.toFixed(1)).toLocaleString(i18next.language)}s` : duration(s));

/** How long a part took, counting up while it goes on. */
export const Took = ({ part }: { part: Part }) => <>{part.since ? <Lasted of={{ status: "running", started_at: part.since }} /> : took(part.secs)}</>;

const said = (l: LogLine) => l.spans.map((s) => s.text).join("").trim();

/** What the runner writes, in red, as a step goes wrong (forgust-runner-agent's `ended` and the
 *  programs it misses; forgust-runner's artifacts). */
const WRONG = /^(Step `.*`(: | exited with code (\d+)| was killed by signal | timed out| couldn't start: )|`.+` isn't (in this image|there)|Artifacts not (up|down)loaded: |The step's files were not kept: |The Docker action can't run: )/;

export type Steps = Map<string, { section: string; name: string; failed: boolean }>;

/**
 * A job's steps as its log says them, by id: their section (`step_2_build`, the id as the runner
 * writes it there), their name, and whether they failed it. The server is told when a step starts,
 * not how it ended, and others may follow the one that failed: only the log knows.
 */
export function stepsOf(log: Parsed, j: S["JobDetail"]): Steps {
  const wrong = new Set<string>();
  if (j.status === "failed")
    for (const l of log.lines) {
      const how = l.section && l.spans[0]?.style.bold ? WRONG.exec(said(l)) : null;
      // one allowed to fail is said too: not the one the job's own code comes from
      if (how && !(how[3] && j.exit_code != null && Number(how[3]) !== j.exit_code)) wrong.add(l.section!);
    }
  const steps: Steps = new Map();
  for (const [section, header] of log.sections) {
    const id = /^step_\d+_(.+)$/.exec(section)?.[1];
    // a section inside another is a group of its step's output, or its summary
    if (id && !header.section) steps.set(id, { section, name: said(header), failed: wrong.has(section) });
  }
  return steps;
}

const GROUP: Record<string, Group> = {
  prepare: "setup",
  image_pull: "setup",
  services: "setup",
  container_start: "setup",
  cache_restore: "setup",
  artifacts_download: "setup",
  step: "step",
};

/** A job's time, part by part, in the order it went: the wait for a runner, then each phase. */
export function partsOf(j: S["JobDetail"], steps: Steps): Part[] {
  const parts: Part[] = j.phases.map((p, i) => {
    // the id as the runner writes it in the section's name
    const step = p.step ? steps.get(p.step.replace(/[^A-Za-z0-9_.-]/gu, "_")) : undefined;
    const name = step?.name || p.step;
    return {
      key: `${i}`,
      group: GROUP[p.kind] ?? "after",
      kind: p.kind,
      ...phaseLabel(p.kind, name),
      secs: p.duration ?? 0,
      since: p.duration == null && isActive(j.status) ? p.started_at : undefined,
      failed: !!step?.failed,
      section: step?.section,
    };
  });
  // the runner itself gave up (an image it can't pull, the job's time that ran out): where it was
  if (j.status === "failed" && j.failure_reason !== "script_failure" && !parts.some((p) => p.failed)) {
    const last = parts.filter((p) => p.kind !== "cleanup").pop();
    if (last) last.failed = true;
  }
  if (j.queued_duration != null) parts.unshift({ key: "wait", group: "wait", kind: "wait", label: say("strip.waiting"), command: false, secs: j.queued_duration, failed: false });
  return parts;
}

const AFTER: Record<string, "strip.cache" | "strip.artifacts" | "strip.cleanup"> = { cache_save: "strip.cache", artifacts_upload: "strip.artifacts", cleanup: "strip.cleanup" };
/** What a group is called: the wait, the set up, the steps, then what the job kept. */
function word(t: TFunction<"ci">, group: Group, ps: Part[]) {
  if (group !== "after") return group === "step" ? PHASE.step : t(`strip.${group}`);
  const all = [...new Set(ps.map((p) => (AFTER[p.kind] ? t(AFTER[p.kind]) : p.label.toLowerCase())))].reduce((a, b) => t("both", { a, b }));
  return all[0].toUpperCase() + all.slice(1);
}

const most = (ps: Part[]) => ps.reduce((a, p) => (p.secs > a.secs ? p : a));

/** The parts as long as they are now, and the tone of each. */
function useTimed(all: Part[], allowed?: boolean) {
  const now = useNow(all.some((p) => p.since));
  const parts = all.map((p) => (p.since ? { ...p, secs: Math.max(0, now - Date.parse(p.since) / 1000) } : p));
  const steps = parts.filter((p) => p.group === "step");
  const longest = steps.length > 1 ? most(steps) : undefined;
  return { parts, tone: (p: Part) => (p.failed ? (allowed ? " allowed" : " failed") : p.since ? " live" : p === longest ? " longest" : "") };
}

/** A job's time on one line: each part in its place, as wide as it lasted. A step leads to its place
 *  in the log (`onStep`); without it, a picture alone. */
export function TimeBar({ parts: all, allowed, onStep }: { parts: Part[]; allowed?: boolean; onStep?: (section: string) => void }) {
  const { t } = useTranslation("ci");
  const { parts, tone } = useTimed(all, allowed);
  return (
    <span className={`time-bar${parts.length > 60 ? " many" : ""}`} aria-hidden={!onStep || undefined}>
      {parts
        .filter((p) => p.secs > 0 || p.since || p.failed)
        .map((p) => {
          const long = took(p.secs, !!p.since);
          const what = { className: `time-part ${p.group}${tone(p)}`, style: { flexGrow: Math.max(p.secs, 0.001) }, title: `${p.label} · ${long}` };
          return p.section && onStep ? (
            <button key={p.key} type="button" {...what} aria-label={t("strip.to_log", { name: p.label, time: long })} onClick={() => onStep(p.section!)} />
          ) : (
            <span key={p.key} {...what} />
          );
        })}
    </span>
  );
}

/** Where a job's time went: its bar, then what it adds up to, in words. */
export function TimeStrip({ parts: all, allowed, onStep }: { parts: Part[]; allowed?: boolean; onStep: (section: string) => void }) {
  const { t } = useTranslation("ci");
  const { parts, tone } = useTimed(all, allowed);
  const groups = (["wait", "setup", "step", "after"] as const)
    .map((group) => {
      const ps = parts.filter((p) => p.group === group);
      return { group, ps, secs: ps.reduce((n, p) => n + p.secs, 0) };
    })
    // nothing to say of a tenth of a second, unless that is where it is, or went wrong
    .filter(({ ps, secs }) => secs >= 0.1 || ps.some((p) => p.since || p.failed));
  return (
    <div className="time-strip">
      <dt className="visually-hidden">{t("strip.label")}</dt>
      <dd>
        <TimeBar parts={all} allowed={allowed} onStep={onStep} />
        <ul className="time-said">
          {groups.map(({ group, ps, secs }) => (
            <li key={group}>
              <i className={`time-key ${group}`} aria-hidden />
              <span>
                {word(t, group, ps)} <b>{took(secs, ps.some((p) => p.since))}</b>
                <Named group={group} ps={ps} most={most(ps)} half={secs / 2} tone={tone} />
              </span>
            </li>
          ))}
        </ul>
      </dd>
    </div>
  );
}

/** The part of a group to name: where the job failed, where it is, else what took most of it. */
function Named({ group, ps, most, half, tone }: { group: Group; ps: Part[]; most: Part; half: number; tone: (p: Part) => string }) {
  const { t } = useTranslation("ci");
  const wrong = ps.filter((p) => p.failed);
  const going = ps.find((p) => p.since);
  const named = wrong.length ? wrong : going ? [going] : ps.length > 1 && (group === "step" || most.secs > half) ? [most] : [];
  // a group of one part is named already, unless it is a step or went wrong
  if (!named.length || (ps.length === 1 && group !== "step" && !wrong.length)) return null;
  const names = named.map((p, i) => (
    <span key={p.key}>
      {i > 0 && i < named.length - 1 && ", "}
      <span className={`time-name${p.command ? " mono" : ""}${p.failed ? tone(p) : ""}`}>{group === "step" ? p.label : p.label.toLowerCase()}</span>
    </span>
  ));
  const list = names.length > 1 ? <Trans t={t} i18nKey="strip.names" components={{ list: <>{names.slice(0, -1)}</>, last: names[names.length - 1] }} /> : names;
  return (
    <span className="muted">
      <Trans t={t} i18nKey={wrong.length ? "strip.failed_in" : going ? "strip.now" : group === "step" ? "strip.longest" : "strip.most"} components={{ names: <>{list}</> }} />
      {named.length === 1 && ps.length > 1 && ` ${took(named[0].secs, !!named[0].since)}`}
    </span>
  );
}
