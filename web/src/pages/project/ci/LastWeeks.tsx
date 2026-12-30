import { useLayoutEffect, useRef, useState, type RefObject } from "react";
import { Link } from "react-router-dom";
import { useTranslation } from "react-i18next";
import { Clock } from "lucide-react";
import type { S } from "../../../api/client";
import { ShowMore } from "../../../components/ui";
import { dayTime, inLocale } from "../../../words";
import { versionOf } from "../deploy";
import { StatusIcon, useMinute } from "./Status";
import { COMING, comingOf, untagged, type EnvRow } from "./envParts";

type Ran = S["RecentDeployment"];

/** Today and the days before it that the strip shows. */
const DAYS = 14;
/** In pixels: what ran shows, however short a time it did; so does what runs now. */
const LEAST = 6;
const LIVE = 10;
/** What a character of a name takes in a block, and what is around it; a count's figures, in the page's font. */
const LETTER = 7.6;
const AROUND = 19;
const FIGURE = 8;
/** Failures closer than this share their dot. */
const APART = 12;
const LANES = 6;

/** Each of these days, at its midnight. */
function daysOf(now: number) {
  const d = new Date(now);
  return Array.from({ length: DAYS }, (_, i) => new Date(d.getFullYear(), d.getMonth(), d.getDate() - DAYS + 1 + i).getTime());
}

/** What ran for a while, `x` pixels from the lane's start: a version, or those of a same day that have no room for their
 *  names. `says`: its name, or how many they are, where that shows whole. */
type Block = { all: Ran[]; from: number; to: number; x: number; end: number; named: boolean; says?: string };

/** What ran in an environment from `first` on, drawn over `width` pixels, and what failed there. */
export function laneOf(ran: Ran[], first: number, now: number, width: number) {
  const x = (at: number) => ((Math.max(at, first) - first) / (now - first)) * width;
  const day = (at: number) => new Date(Math.max(at, first)).toDateString();
  // the same commit again changed nothing
  const went = ran.filter((d) => d.success).filter((d, i, all) => d.sha !== all[i - 1]?.sha);
  const blocks: Block[] = [];
  went.forEach((d, i) => {
    const next = went[i + 1];
    const [from, to] = [Date.parse(d.at), next ? Date.parse(next.at) : now];
    // gone before the first of these days
    if (to <= first) return;
    const named = x(to) - x(from) >= versionOf(d).length * LETTER + AROUND;
    const before = blocks.at(-1);
    if (next && !named && before && !before.named && day(before.from) === day(from)) Object.assign(before, { all: [...before.all, d], to });
    else blocks.push({ all: [d], from, to, x: 0, end: 0, named });
  });
  // each as wide as it lasted; the shortest are given a little more, taken from those beside them
  let at = 0;
  for (const b of blocks) {
    b.x = Math.max(x(b.from), at);
    b.end = at = Math.max(x(b.to), b.x + LEAST);
  }
  let limit = width;
  for (const b of [...blocks].reverse()) {
    b.end = Math.min(b.end, limit);
    b.x = limit = Math.max(0, Math.min(b.x, b.end - (b.to === now ? LIVE : LEAST)));
    const count = String(b.all.length);
    if (b.all.length === 1) b.says = b.named ? versionOf(b.all[0]) : undefined;
    else if (b.end - b.x >= count.length * FIGURE + 5) b.says = count;
  }
  const fails: { all: Ran[]; x: number }[] = [];
  for (const d of ran.filter((r) => !r.success && Date.parse(r.at) >= first)) {
    const at = x(Date.parse(d.at));
    const before = fails.at(-1);
    if (before && at - before.x < APART) before.all.push(d);
    else fails.push({ all: [d], x: at });
  }
  return { blocks, fails };
}

/** How wide a box is, measured before it is drawn. */
function useWidth() {
  const box = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(0);
  useLayoutEffect(() => {
    const el = box.current!;
    const measure = () => setWidth(el.clientWidth);
    measure();
    const watch = new ResizeObserver(measure);
    watch.observe(el);
    return () => watch.disconnect();
  }, []);
  return [box, width] as const;
}

/** What ran where these last two weeks: a lane for each environment, a block for each version, a red dot for each
 *  deployment that failed. */
export function LastWeeks({ web, envs, recent }: { web: string; envs: EnvRow[]; recent: Ran[] }) {
  const now = useMinute();
  const days = daysOf(now);
  const dates = recent.map((d) => Date.parse(d.at));
  // nothing was deployed since, or nothing before today: the cards say it all
  const tells = dates.some((at) => at >= days[0]) && dates.some((at) => at < days[DAYS - 1]);
  return tells ? <Weeks web={web} envs={envs} recent={recent} now={now} days={days} /> : null;
}

function Weeks({ web, envs, recent, now, days }: { web: string; envs: EnvRow[]; recent: Ran[]; now: number; days: number[] }) {
  const { t } = useTranslation("ci");
  const [all, setAll] = useState(false);
  const [box, width] = useWidth();
  const lanes = envs.flatMap((e) => {
    const ran = recent.filter((d) => d.environment_id === e.id);
    return ran.length ? [{ e, ...laneOf(ran, days[0], now, width) }] : [];
  });
  // never a button for a single one
  const shown = all || lanes.length <= LANES + 1 ? lanes : lanes.slice(0, LANES);
  const counted = shown.flatMap((l) => l.blocks).find((b) => b.all.length > 1 && b.says);
  return (
    <section className="stack env-weeks-box" aria-label={t("env.weeks")}>
      <div className="section-head">
        <h2 className="section-title">{t("env.weeks")}</h2>
        <div className="env-weeks-key">
          {counted && (
            <span>
              <i className="env-ran several" aria-hidden>
                {counted.says}
              </i>{" "}
              {t("env.weeks_several", { count: counted.all.length })}
            </span>
          )}
          {shown.some((l) => l.fails.length) && (
            <span>
              <i className="dot" aria-hidden /> {t("env.weeks_failed")}
            </span>
          )}
        </div>
      </div>
      <div className="card env-weeks">
        <Days box={box} width={width} days={days} now={now} />
        {shown.map(({ e, blocks, fails }) => (
          <Lane key={e.id} page={`${web}/-/environments/${e.id}`} e={e} blocks={blocks} fails={fails} now={now} />
        ))}
      </div>
      {shown.length < lanes.length && <ShowMore says={t("env.more", { count: lanes.length - shown.length })} onClick={() => setAll(true)} />}
    </section>
  );
}

/** The days, over what the lanes draw, as wide as each of them (`box`): those that have room for their number. */
function Days({ box, width, days, now }: { box: RefObject<HTMLDivElement | null>; width: number; days: number[]; now: number }) {
  let taken = 0;
  return (
    <div className="env-days" aria-hidden>
      <div ref={box}>
        {days.map((d, i) => {
          const x = ((d - days[0]) / (now - days[0])) * width;
          const says = inLocale(new Date(d), { day: "numeric", ...((i === 0 || new Date(d).getDate() === 1) && { month: "short" }) });
          if (x < taken) return null;
          taken = x + says.length * 6.6 + 9;
          return (
            <span key={d} style={{ left: x }}>
              {says}
            </span>
          );
        })}
      </div>
    </div>
  );
}

function Lane({ page, e, blocks, fails, now }: { page: string; e: EnvRow; now: number } & ReturnType<typeof laneOf>) {
  const { t } = useTranslation("ci");
  const newest = e.last_deployment;
  const how = newest && newest.id !== e.live?.id ? comingOf(newest, e.to_start) : undefined;
  const when = (at: number) => dayTime(at, now);
  const says = ({ all, from, to }: Block) => {
    const version = versionOf(all[0]);
    if (all.length > 1) return t("env.ran_several", { count: all.length, from: when(from), to: when(to) });
    return to === now ? t("env.runs_since", { version, when: when(from) }) : t("env.ran", { version, from: when(from), to: when(to) });
  };
  const failed = (all: Ran[]) => {
    const at = when(Date.parse(all.at(-1)!.at));
    return all.length > 1 ? t("env.failed_several", { count: all.length, when: at }) : t("env.failed_there", { version: versionOf(all[0]), when: at });
  };
  /** Where it leads: the last of them, on the environment's page. */
  const to = (all: Ran[]) => `${page}#deployment-${all.at(-1)!.iid}`;
  return (
    <div className="env-lane">
      <Link className="env-lane-name" to={page}>
        {e.name}
      </Link>
      <div className="env-lane-ran">
        {blocks.map((b) => (
          <Link
            key={b.all[0].iid}
            className={`env-ran${b.to === now ? " runs" : ""}${b.all.length > 1 ? " several" : ""}`}
            to={to(b.all)}
            style={{ left: b.x, width: Math.max(3, b.end - b.x - 3) }}
            title={says(b)}
            aria-label={says(b)}
          >
            {b.says}
          </Link>
        ))}
        {fails.map(({ all, x }) => (
          <Link key={all[0].iid} className="env-failed" to={to(all)} style={{ left: x }} title={failed(all)} aria-label={failed(all)} />
        ))}
        {how && how !== "failed" && <Next to={page} how={how} says={untagged(t(COMING[how], { version: versionOf(newest!) }))} />}
      </div>
    </div>
  );
}

/** What waits, or is on its way, after what runs. */
const Next = ({ to, how, says }: { to: string; how: string; says: string }) => (
  <Link className={`env-lane-next ${how}`} to={to} title={says} aria-label={says}>
    {how === "runs" ? <StatusIcon status="running" size={13} /> : <Clock size={13} aria-hidden />}
  </Link>
);
