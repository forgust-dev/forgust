/* How the charts and the stats write their numbers: durations, days, shares and changes.
 * Apart from components/charts.tsx, which brings the chart library: a page of the main
 * bundle (the Overview) can write a day without loading it. In the language chosen: a component
 * that calls these also calls `useTranslation`. */
import i18next from "i18next";
import { inLocale } from "../words";

/* A duration is written one way everywhere, as a job's (ci/Status.tsx `duration`): "450ms", "1.2s",
 * "36s", "2m 5s", "40m", "3.5h", then days in words. */

/** A duration in seconds in its largest unit: "36s", "40m", "3.5h", "2.1 days", "5 weeks". */
export function span(secs?: number | null): string {
  if (secs == null) return "–";
  const { t } = i18next;
  // one decimal under 10, without a trailing ".0"
  const n = (v: number) => (v < 10 ? Number(v.toFixed(1)) : Math.round(v));
  const m = secs / 60;
  if (m < 1) return t("numbers.seconds", { n: Math.round(secs) });
  if (m < 60) return t("numbers.minutes", { n: Math.round(m) });
  const h = m / 60;
  if (h < 23.95) return t("numbers.hours", { n: n(h) });
  const d = h / 24;
  // a number and its word never part at the end of a line: a no-break space between them
  if (d < 14) return t("numbers.days", { count: n(d) });
  const w = d / 7;
  return w < 9 ? t("numbers.weeks", { count: Math.round(w) }) : t("numbers.months", { count: Math.round(d / 30) });
}

/** How long a test took, to the millisecond under a second: "450ms", "1.2s", "2m 5s". */
export function took(secs: number): string {
  const { t } = i18next;
  if (secs < 1) return secs > 0 && secs < 0.0005 ? t("numbers.under_ms") : t("numbers.ms", { n: Math.round(secs * 1000) });
  if (secs < 60) return t("numbers.seconds", { n: Number(secs.toFixed(1)) });
  const s = Math.round(secs);
  return s < 3600
    ? t("numbers.minutes_seconds", { m: Math.floor(s / 60), s: s % 60 })
    : t("numbers.hours_minutes", { h: Math.floor(s / 3600), m: Math.floor((s % 3600) / 60) });
}

/** A day (`YYYY-MM-DD`, a week's Monday) on a chart's axis: "Nov 24". */
export function day(d: string): string {
  return inLocale(new Date(`${d}T00:00:00`), { month: "short", day: "numeric" });
}

/** A share in percent, one decimal: "84.4%"; of nothing: "–". */
export function percent(n?: number | null, of = 100): string {
  return n == null || of <= 0 ? "–" : i18next.t("numbers.percent", { n: Math.round((n / of) * 1000) / 10 });
}

/** A change in percentage points: "+1.2 pts", "−0.4 pts", "no change". */
export function points(d: number): string {
  const r = Math.round(d * 10) / 10;
  return r === 0 ? i18next.t("numbers.no_change") : i18next.t(r > 0 ? "numbers.up" : "numbers.down", { n: Math.abs(r) });
}
