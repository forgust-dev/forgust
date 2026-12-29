import { useEffect, useLayoutEffect, useRef, type CSSProperties, type MouseEvent } from "react";
import { Link } from "react-router-dom";
import { useTranslation } from "react-i18next";
import { ChevronDown, ChevronLeft, ChevronRight } from "lucide-react";
import { localIso } from "../../../dates";
import { glideTo } from "../../../shell/scroll";
import { day, inLocale } from "../../../words";
import type { Ctx } from "../Project";
import { datesOf, leftOf, overdue, progressOf, shareOf, When, type M } from "./stands";

/** A day as a number, the same from one day to the next all year long (the clocks change). */
const at = (iso: string) => {
  const [y, m, d] = iso.split("-").map(Number);
  return Date.UTC(y, m - 1, d) / 86_400_000;
};
/** The first day of a month, `more` months after the one `iso` is in. */
const month = (iso: string, more = 0) => {
  const [y, m] = iso.split("-").map(Number);
  return new Date(y, m - 1 + more, 1);
};
/** Years a calendar goes back, and ahead: what is further is under it, with its date. */
const FAR = 5;
const reach = (years: number) => `${Number(localIso().slice(0, 4)) + years}${localIso().slice(4)}`;

/** The milestones on a calendar, a line each: a bar from the day one starts to the day it is due, filled
 *  with what is done. One that says no first day goes from today to its date. It is as wide as the page,
 *  or scrolls once its months have no room, today in view. `brief`: a closed one is only where the others
 *  come from, its end alone needs to show; `earlier`: how many closed ones are not shown, and what does. */
export function Calendar({ ctx, list, brief, earlier }: { ctx: Ctx; list: M[]; brief: boolean; earlier?: { count: number; show: () => void } }) {
  const { t } = useTranslation("milestones");
  const today = localIso();
  const [from, to] = [reach(-FAR), reach(FAR)];
  const inReach = (m: M) => !!m.due_date && m.due_date >= from && m.due_date <= to;
  const drawn = list.filter(inReach).sort((a, b) => a.due_date!.localeCompare(b.due_date!));
  const rest = list.filter((m) => !inReach(m));

  const starts = (m: M) => (m.start_date && m.start_date <= m.due_date! ? m.start_date : null);
  const days = [today, ...drawn.flatMap((m) => [(!(brief && m.state === "closed") && starts(m)) || m.due_date!, m.due_date!])].map((d) => (d < from ? from : d)).sort();
  const months: Date[] = [];
  for (let d = month(days[0]); d <= month(days.at(-1)!, 1); d = new Date(d.getFullYear(), d.getMonth() + 1, 1)) months.push(d);
  const [first, end] = [months[0], month(localIso(months.at(-1)), 1)].map((d) => at(localIso(d)));
  const place = (n: number) => ((n - first) / (end - first)) * 100;
  // past a year, a month's name comes back: it says which year
  const years = months.length > 12;

  // opened on today, where its months take more than the page; on the last one when they all are far behind
  const box = useRef<HTMLDivElement>(null);
  const line = useRef<HTMLSpanElement>(null);
  useLayoutEffect(() => {
    const [b, l] = [box.current, line.current];
    if (!b || !l || b.scrollWidth <= b.clientWidth) return;
    const view = b.getBoundingClientRect();
    const to = (x: number, share: number) => (b.scrollLeft += x - view.left - view.width * share);
    to(l.getBoundingClientRect().left, 0.6);
    const ends = [...b.querySelectorAll(".ms-cal-bar")].map((bar) => bar.getBoundingClientRect().right);
    if (ends.length > 0 && Math.max(...ends) < view.left + view.width * 0.3) to(Math.max(...ends), 0.8);
  }, [months.length]);

  // a line whose bar is out of the box says on which side: its date stands there (`.ms-cal-away`)
  useEffect(() => {
    const b = box.current;
    const names = b?.querySelector<HTMLElement>("li > .ms-cal-name");
    if (!b || !names) return;
    const beside = getComputedStyle(names.parentElement!).gridTemplateColumns.includes(" ") ? names.offsetWidth : 0;
    const seen = new IntersectionObserver(
      (bars) => {
        for (const { target, isIntersecting, boundingClientRect: r, rootBounds } of bars) {
          target.closest("li")!.dataset.away = isIntersecting ? "" : r.left < rootBounds!.left ? "before" : "after";
        }
      },
      { root: b, rootMargin: `0px 0px 0px -${beside}px` },
    );
    for (const bar of b.querySelectorAll(".ms-cal-bar")) seen.observe(bar);
    return () => seen.disconnect();
  });
  const toBar = (e: MouseEvent) => glideTo(e.currentTarget.closest("li")!.querySelector(".ms-cal-bar"), "nearest", "center");

  const ticks = months.slice(1).map((d) => <i key={d.getTime()} style={{ left: `${place(at(localIso(d)))}%` }} />);
  const page = (m: M) => `${ctx.web}/-/milestones/${m.id}`;
  /** What the bar draws, in words: nothing where all is done. */
  const doneIn = (m: M) => {
    const { done, total } = progressOf(m);
    return leftOf(m) > 0 ? t("done_of", { count: done, total }) : null;
  };
  // the day it is due in full: where it falls on the calendar only tells the week
  const name = (m: M) => (
    <div className="ms-cal-name">
      <Link to={page(m)}>{m.title}</Link>
      <span className="ms-cal-when">
        <When m={m} />
        {m.due_date && <span className="muted small nowrap">{datesOf({ ...m, start_date: null })}</span>}
      </span>
    </div>
  );
  return (
    <div className={`ms-cal${years ? " years" : ""}`} style={{ "--months": months.length } as CSSProperties}>
      {earlier && (
        <div className="ms-cal-earlier">
          <button type="button" className="btn small flow-fold" onClick={earlier.show}>
            {t("earlier", { count: earlier.count })} <ChevronDown size={14} />
          </button>
        </div>
      )}
      {drawn.length > 0 && (
        <div className="ms-cal-box" ref={box}>
          <div className="ms-cal-head" aria-hidden>
            <span />
            <div className="ms-cal-track">
              {months.map((d) => (
                <span key={d.getTime()} className="ms-cal-month" style={{ left: `${place(at(localIso(d)))}%` }}>
                  {inLocale(d, years ? { month: "short", year: "numeric" } : { month: "short" })}
                </span>
              ))}
              <span className="ms-cal-today" ref={line} style={{ left: `clamp(24px, ${place(at(today))}%, calc(100% - 24px))` }}>
                {t("today")}
              </span>
            </div>
          </div>
          <ul>
            {drawn.map((m) => {
              const begins = starts(m);
              const due = place(at(m.due_date!) + 1);
              // without a first day: from today, for one still to come
              const since = Math.max(0, place(at(begins ?? (m.state === "active" && m.due_date! > today ? today : m.due_date!))));
              const closed = m.state === "closed";
              const says = doneIn(m);
              const share = shareOf(m);
              const looks = [!closed && says && overdue(m.due_date) && "late", !begins && "nostart", begins && at(begins) < first && "before", share === 1 && "whole"].filter(Boolean);
              return (
                <li key={m.id} className={closed ? "past" : undefined}>
                  {name(m)}
                  <div className="ms-cal-track">
                    {ticks}
                    <i className="now" style={{ left: `${place(at(today))}%` }} />
                    <Link
                      to={page(m)}
                      tabIndex={-1}
                      aria-hidden
                      title={[datesOf(m), progressOf(m).title].join("\n")}
                      className={["ms-cal-bar", ...looks].join(" ")}
                      style={{ right: `${100 - due}%`, width: `${due - since}%` }}
                    >
                      {share > 0 && <i style={{ width: `${share * 100}%` }} />}
                    </Link>
                    {says && (
                      <span className="ms-cal-says" style={{ "--from": `${since}cqw`, "--to": `${due}cqw`, "--now": `${place(at(today))}cqw` } as CSSProperties}>
                        {says}
                      </span>
                    )}
                  </div>
                  <button type="button" className="ms-cal-away" title={t("to_bar")} onClick={toBar}>
                    <ChevronLeft size={14} aria-hidden />
                    {day(m.due_date!)}
                    <ChevronRight size={14} aria-hidden />
                  </button>
                </li>
              );
            })}
          </ul>
        </div>
      )}
      {rest.length > 0 && (
        <ul className="ms-cal-rest">
          {rest.map((m) => (
            <li key={m.id} className={m.state === "closed" ? "past" : undefined}>
              {name(m)}
              <span className="muted small">{doneIn(m) ?? (m.state === "active" && progressOf(m).total === 0 && t("empty"))}</span>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
