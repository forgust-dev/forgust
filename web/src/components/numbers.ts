/* How the charts and the stats write their numbers: durations, days, shares and changes.
 * Apart from components/charts.tsx, which brings the chart library: a page of the main
 * bundle (the Overview) can write a day without loading it. */

/** A duration in seconds in its largest unit: "40 min", "3.5 h", "2.1 days", "5 weeks". */
export function span(secs?: number | null): string {
  if (secs == null) return "–";
  // one decimal under 10, without a trailing ".0"
  const n = (v: number) => (v < 10 ? String(Number(v.toFixed(1))) : String(Math.round(v)));
  const m = secs / 60;
  if (m < 1) return `${Math.round(secs)} s`;
  if (m < 60) return `${Math.round(m)} min`;
  const h = m / 60;
  if (h < 23.95) return `${n(h)} h`;
  const d = h / 24;
  if (d < 14) return `${n(d)} day${n(d) === "1" ? "" : "s"}`;
  const w = d / 7;
  return w < 9 ? `${Math.round(w)} weeks` : `${Math.round(d / 30)} months`;
}

/** A day (`YYYY-MM-DD`, a week's Monday) on a chart's axis: "Nov 24". */
export function day(d: string): string {
  return new Date(`${d}T00:00:00`).toLocaleDateString(undefined, { month: "short", day: "numeric" });
}

/** A share in percent, one decimal: "84.4 %"; of nothing: "–". */
export function percent(n?: number | null, of = 100): string {
  return n == null || of <= 0 ? "–" : `${Math.round((n / of) * 1000) / 10} %`;
}

/** A change in percentage points: "+1.2 pts", "−0.4 pts", "no change". */
export function points(d: number): string {
  const r = Math.round(d * 10) / 10;
  return r === 0 ? "no change" : `${r > 0 ? "+" : "−"}${Math.abs(r)} pts`;
}
