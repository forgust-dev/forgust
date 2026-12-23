import { Link } from "react-router-dom";
import type { TFunction } from "i18next";
import { Trans, useTranslation } from "react-i18next";
import type { S } from "../../../api/client";
import { Lasted, StatusIcon, duration, isActive, statusWord, useNow } from "./Status";
import { until } from "../../../words";

type Job = S["JobDto"];
type Span = { from: number; to: number };

const ms = (t?: string | null) => (t ? Date.parse(t) : NaN);

/** When a job waited and ran, first to last (`now` while it goes on). */
function spanOf(j: Job, now: number): Span {
  const from = ms(j.queued_at);
  const last = Number.isNaN(ms(j.started_at)) ? from : ms(j.started_at);
  return { from, to: j.finished_at ? ms(j.finished_at) : isActive(j.status) ? Math.max(now, last) : last };
}

/** Round times for an axis, in seconds. */
const ROUND = [1, 2, 5, 10, 15, 30, 60, 120, 300, 600, 900, 1800, 3600, 7200, 10_800, 21_600, 43_200, 86_400];
const roundTime = (s: number) => [s >= 3600 && `${Math.floor(s / 3600)}h`, s % 3600 >= 60 && `${Math.floor((s % 3600) / 60)}m`, s % 60 > 0 && `${s % 60}s`].filter(Boolean).join(" ") || "0";

/** The share of the axis a cut takes, and how far from one a round time is left out. */
const CUT = 0.05;
const NEAR_CUT = 0.07;

/**
 * One clock for several spans of time: where a moment falls on it, from 0 to 1, and its round
 * times. A long while in which nothing waited nor ran (a manual job started two hours later) is
 * cut short, or the jobs would be lines of a pixel. While something is `live`, it ends on a round
 * time: the bars grow in it, and it doesn't move under them each second.
 */
function clock(spans: Span[], live: boolean) {
  const sorted = [...spans].sort((a, b) => a.from - b.from);
  // the spans end to end, over the gaps no longer than this
  const joined = (gap: number) =>
    sorted.reduce<Span[]>((done, s) => {
      const last = done[done.length - 1];
      if (last && s.from - last.to <= gap) last.to = Math.max(last.to, s.to);
      else done.push({ ...s });
      return done;
    }, []);
  const length = (all: Span[]) => all.reduce((t, s) => t + (s.to - s.from) / 1000, 0);
  // what is drawn to scale, and how many seconds come before each
  const drawn = joined(Math.max(length(joined(0)) * 200, 5000));
  const before = drawn.map((_, i) => length(drawn.slice(0, i)));
  const secs = length(drawn);
  const step = ROUND.find((s) => secs / s <= 7) ?? Math.ceil(secs / 7 / 86_400) * 86_400;
  const end = live ? (Math.floor(secs / step) + 1) * step : Math.max(secs, 0.001);
  const cut = end * CUT;
  const whole = end + cut * (drawn.length - 1);
  const cuts = drawn.slice(1).map((s, i) => ({ at: (before[i + 1] + cut * i) / whole, secs: (s.from - drawn[i].to) / 1000 }));
  return {
    cuts,
    /** How wide each cut is. */
    cut: cut / whole,
    at: (t: number) => {
      const i = Math.max(0, drawn.filter((s) => s.from <= t).length - 1);
      return (before[i] + cut * i + Math.max(0, t - drawn[i].from) / 1000) / whole;
    },
    ticks: Array.from({ length: Math.floor(end / step) + 1 }, (_, n) => n * step)
      .map((t) => ({ t, at: (t + cut * (before.filter((b) => b <= t).length - 1)) / whole }))
      .filter((k) => cuts.every((c) => Math.abs(c.at + cut / whole / 2 - k.at) > NEAR_CUT)),
  };
}

/** Why a job is not on the clock: what it waits for, or that it won't run. */
function notYet(t: TFunction<"ci">, j: Job, jobs: Job[]): string {
  if (j.status === "manual") return t("clock.manual");
  if (j.status === "scheduled") return j.scheduled_at ? t("clock.starts", { when: until(j.scheduled_at) }) : t("clock.starts_later");
  if (j.status === "waiting_for_resource") return t("clock.resource");
  if (j.status !== "created") return statusWord(j.status, j.allow_failure);
  const on = jobs.filter((o) => j.needs.includes(o.name) && !o.finished_at);
  return on.length > 0 ? t("after", { name: on.map((o) => o.name).join(", ") }) : "";
}

/**
 * Jobs on one clock, a row each, leading to its log: when it waited for a runner, when it ran, its
 * earlier tries; those of `path`, each waiting for the one before, are what made it last.
 */
export function JobsClock({ web, jobs, path }: { web: string; jobs: Job[]; path: Job[] }) {
  const { t } = useTranslation("ci");
  const live = jobs.some((j) => j.queued_at && isActive(j.status));
  const now = useNow(live) * 1000;
  const latest = jobs.filter((j) => !j.retried);
  // what runs or ran first, as it started; then what waits for a runner; then the rest
  const order = (j: Job) => [j.started_at ? 0 : 1, ms(j.started_at ?? j.queued_at), j.depth, j.id];
  const rows = latest
    .filter((j) => j.queued_at)
    .sort((a, b) => {
      const [x, y] = [order(a), order(b)];
      const i = x.findIndex((v, n) => v !== y[n]);
      return i < 0 ? 0 : x[i] - y[i];
    });
  const later = latest.filter((j) => !j.queued_at);
  const triesOf = (j: Job) => [...jobs.filter((o) => o.retried && o.name === j.name && o.queued_at), j];
  const c = rows.length > 0 ? clock(rows.flatMap(triesOf).map((j) => spanOf(j, now)), live) : undefined;
  const pct = (x: number) => `${x * 100}%`;
  const place = (s: Span) => ({ left: pct(c!.at(s.from)), width: pct(Math.max(0, c!.at(s.to) - c!.at(s.from))) });
  const on = new Set(path.map((j) => j.id));
  const row = new Map(rows.map((j, i) => [j.id, i]));
  const tone = (j: Job) => (j.retried ? "try" : j.status === "failed" ? (j.allow_failure ? "allowed" : "failed") : isActive(j.status) ? "live" : on.has(j.id) ? "longest" : "");
  return (
    <div className="clock">
      {c && (
        <div className="clock-axis" aria-hidden>
          <span className="clock-track">
            {c.ticks.map((k) => (
              <i key={k.t} style={{ left: pct(k.at) }}>
                {roundTime(k.t)}
              </i>
            ))}
            {c.cuts.map((k) => (
              <i key={k.at} className="clock-later" style={{ left: pct(k.at + c.cut / 2) }}>
                {t("clock.later", { time: duration(k.secs) })}
              </i>
            ))}
          </span>
        </div>
      )}
      <div className="clock-rows">
        {c && (
          <div className="clock-lines" aria-hidden>
            <span className="clock-track">
              {c.ticks.map((k) => (
                <i key={k.t} style={{ left: pct(k.at) }} />
              ))}
              {c.cuts.map((k) => (
                <i key={k.at} className="clock-cut" style={{ left: pct(k.at), width: pct(c.cut) }} />
              ))}
              {path.slice(1).map((j, i) => {
                // from the end of the one it waited for, down to its own line
                const [a, b] = [row.get(path[i].id), row.get(j.id)];
                if (a == null || b == null || b <= a) return null;
                return <b key={j.id} style={{ ...place({ from: ms(path[i].finished_at), to: ms(triesOf(j)[0].queued_at) }), top: `calc(var(--clock-row) * ${a + 0.5})`, height: `calc(var(--clock-row) * ${b - a})` }} />;
              })}
            </span>
          </div>
        )}
        {rows.map((j) => {
          const ran = j.started_at != null;
          const tries = triesOf(j);
          return (
            <Link key={j.id} to={`${web}/-/jobs/${j.id}`} className="clock-row">
              <span className="clock-name">
                <StatusIcon status={j.status} allowFailure={j.allow_failure} size={15} />
                <span className="ellipsis">{j.name}</span>
              </span>
              <span
                className="clock-track"
                title={[tries.length > 1 && t("clock.try", { n: tries.length }), t("clock.waited", { time: duration(j.queued_duration) || "0s" }), ran && t("clock.ran", { time: duration(j.duration) })].filter(Boolean).join(", ").replace(/^./, (c) => c.toUpperCase())}
              >
                {tries.map((o) => {
                  const s = spanOf(o, now);
                  const start = o.started_at ? ms(o.started_at) : s.to;
                  return (
                    <span key={o.id}>
                      <i className="wait" style={place({ from: s.from, to: start })} />
                      {o.started_at && <i className={tone(o)} style={place({ from: start, to: s.to })} />}
                    </span>
                  );
                })}
              </span>
              <span className="clock-took">{ran ? <Lasted of={j} /> : isActive(j.status) ? t("clock.waiting") : statusWord(j.status)}</span>
            </Link>
          );
        })}
        {later.map((j) => (
          <Link key={j.id} to={`${web}/-/jobs/${j.id}`} className="clock-row later">
            <span className="clock-name">
              <StatusIcon status={j.status} allowFailure={j.allow_failure} size={15} />
              <span className="ellipsis">{j.name}</span>
            </span>
            <span className="clock-track ellipsis">{notYet(t, j, latest)}</span>
          </Link>
        ))}
      </div>
    </div>
  );
}

/** A pipeline's Timeline: how long it took and what made it last, its jobs on one clock, what the tones say. */
export function PipeTimeline({ web, p, path }: { web: string; p: S["PipelineDetail"]; path: Job[] }) {
  const { t } = useTranslation("ci");
  const jobs = p.jobs.filter((j) => !j.retried);
  const ran = jobs.filter((j) => j.started_at);
  const longest = path.length > 1 ? path.reduce((a, j) => ((j.duration ?? 0) > (a.duration ?? 0) ? j : a)) : undefined;
  const waited = path.reduce((n, j) => n + (j.queued_duration ?? 0), 0);
  // the jobs that run by themselves: the others may never
  const own = jobs.filter((j) => j.status !== "manual" && j.status !== "skipped");
  // it stopped on the way (a job retried, or started by hand): start to end is longer than it ran
  const done = p.jobs.filter((j) => j.started_at && j.finished_at);
  const whole = (Math.max(...done.map((j) => ms(j.finished_at))) - Math.min(...done.map((j) => ms(j.started_at)))) / 1000;
  const stopped = whole >= (p.duration ?? 0) + 1;
  const timed = p.jobs.filter((j) => j.queued_at);
  const still = timed.length > 0 ? clock(timed.map((j) => spanOf(j, 0)), false).cuts.reduce((n, c) => n + c.secs, 0) : 0;
  const key = (tone: string, words: string) => (
    <li>
      <i className={`time-key ${tone}`} aria-hidden /> {words}
    </li>
  );
  return (
    <section className="card pipe-time" aria-label={t("timeline_title")}>
      <p>
        {isActive(p.status) && p.started_at ? (
          // while its jobs wait, its time doesn't go up
          <Trans
            t={t}
            i18nKey={p.counts_from ? "clock.running_for" : "clock.so_far"}
            count={own.length}
            values={{ done: own.filter((j) => j.finished_at).length }}
            components={{
              time: (
                <b>
                  <Lasted of={p} />
                </b>
              ),
            }}
          />
        ) : path.length === 0 ? (
          t(isActive(p.status) ? "clock.not_started" : "clock.none_ran")
        ) : (
          <>
            <Trans
              t={t}
              i18nKey={longest ? (stopped ? "clock.work_longest" : "clock.whole_longest") : stopped ? "clock.work" : "clock.whole"}
              values={{ longest: duration(longest?.duration) }}
              components={{ time: <b>{duration(p.duration)}</b>, job: <b>{longest?.name}</b> }}
            />
            {waited >= 1 && ` ${t("clock.kept_waiting", { time: duration(waited) })}`}
            {still > 0 && ` ${t("clock.nothing_ran", { time: duration(still) })}`}
          </>
        )}
      </p>
      <JobsClock web={web} jobs={p.jobs} path={path} />
      {ran.length > 0 && (
        <ul className="time-said">
          {path.length > 1 && key("longest", t("clock.key_longest"))}
          {ran.some((j) => !isActive(j.status) && !path.includes(j)) && key("", t(path.length > 0 ? "clock.key_beside" : "clock.key_done"))}
          {ran.some((j) => isActive(j.status)) && key("live", t("clock.key_running"))}
          {timed.some((j) => j.retried) && key("try", t("clock.key_try"))}
          {timed.some((j) => (j.queued_duration ?? 0) >= 1) && key("wait", t("clock.key_wait"))}
        </ul>
      )}
    </section>
  );
}
