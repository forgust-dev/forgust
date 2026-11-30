import type { ReactNode } from "react";
import { Link } from "react-router-dom";
import type { S } from "../api/client";
import { Badge } from "./ui";

/* Small charts drawn in SVG and HTML, on the site's tokens (no chart library).
 * A series takes the tone of what it counts (opened green, merged violet,
 * closed grey); a value shows on hover (`<title>`), and each chart has a
 * sentence for screen readers. Shown on the `/-/ui` page. */

/** What a series counts, as a tone: its color is the color of that state. */
export type SeriesTone = "ok" | "danger" | "warn" | "info" | "merged" | "neutral";
export type Series = { label: string; tone: SeriesTone };
/** One step of the x axis (a week, a day): its name and a value per series (`null`: none). */
export type Point = { label: string; values: (number | null)[] };

const top = (points: Point[]) => Math.max(0, ...points.flatMap((p) => p.values.map((v) => v ?? 0)));

/** Title, sentence and legend above a chart. */
function ChartHead({ title, sub, series }: { title: ReactNode; sub?: ReactNode; series: Series[] }) {
  return (
    <div className="chart-head">
      <strong className="small">{title}</strong>
      {sub && <span className="small muted">{sub}</span>}
      <span className="grow" />
      {series.length > 1 && (
        <span className="chart-legend small">
          {series.map((s) => (
            <span key={s.label}>
              <i className={`dot chart-tone-${s.tone}`} aria-hidden /> {s.label}
            </span>
          ))}
        </span>
      )}
    </div>
  );
}

function Axis({ points }: { points: Point[] }) {
  if (points.length === 0) return null;
  return (
    <div className="chart-axis small faint">
      <span>{points[0].label}</span>
      {points.length > 1 && <span>{points[points.length - 1].label}</span>}
    </div>
  );
}

/** Columns per step, the series side by side. */
export function ColumnChart({
  title,
  sub,
  series,
  points,
  format = String,
  height = 120,
}: {
  title: ReactNode;
  sub?: ReactNode;
  series: Series[];
  points: Point[];
  format?: (v: number) => string;
  height?: number;
}) {
  const max = top(points);
  const said = series.map((s, i) => `${s.label} ${points.reduce((a, p) => a + (p.values[i] ?? 0), 0)}`).join(", ");
  return (
    <figure className="chart" aria-label={`${typeof title === "string" ? title : "Chart"}: ${said}`}>
      <ChartHead title={title} sub={sub} series={series} />
      <div className="chart-plot" style={{ height }}>
        {max > 0 ? <span className="chart-max small faint">{format(max)}</span> : <span className="chart-empty small faint">Nothing in this period</span>}
        {/* as the admin's pipelines per day: a step's values in its tip (HoverCards styles the title), its columns lit on hover */}
        <div className="chart-cols" aria-hidden>
          {points.map((p, i) => (
            <div
              key={i}
              className="chart-step"
              title={`${p.label}\n${series.map((s, j) => `${s.label}: ${p.values[j] == null ? "–" : format(p.values[j] as number)}`).join("\n")}`}
            >
              {series.map((s, j) => {
                const v = p.values[j] ?? 0;
                return <span key={j} className={`chart-col chart-tone-${s.tone}`} style={{ height: `${max > 0 ? (v / max) * 100 : 0}%` }} />;
              })}
            </div>
          ))}
        </div>
      </div>
      <Axis points={points} />
    </figure>
  );
}

/** A line per series; a step without a value breaks the line. */
export function LineChart({
  title,
  sub,
  series,
  points,
  format = String,
  height = 120,
  fromZero = true,
}: {
  title: ReactNode;
  sub?: ReactNode;
  series: Series[];
  points: Point[];
  format?: (v: number) => string;
  height?: number;
  /** Start the axis at zero (durations, counts), or a little under the lowest value (a percentage that moves little). */
  fromZero?: boolean;
}) {
  const values = points.flatMap((p) => p.values.filter((v): v is number => v != null));
  const high = Math.max(0, ...values);
  const low = fromZero || values.length === 0 ? 0 : Math.max(0, Math.min(...values) - Math.max(1, (high - Math.min(...values)) * 0.25));
  // a little room above the highest point
  const max = low + (high - low) * 1.1;
  const n = points.length;
  const x = (i: number) => (n === 1 ? 50 : (i / (n - 1)) * 100);
  const y = (v: number) => (max > low ? 100 - ((v - low) / (max - low)) * 100 : 100);
  const runs = (j: number) => {
    const out: string[][] = [];
    let run: string[] = [];
    points.forEach((p, i) => {
      const v = p.values[j];
      if (v == null) {
        if (run.length) out.push(run);
        run = [];
      } else run.push(`${x(i)},${y(v)}`);
    });
    if (run.length) out.push(run);
    return out;
  };
  const any = points.some((p) => p.values.some((v) => v != null));
  return (
    <figure className="chart" aria-label={`${typeof title === "string" ? title : "Chart"}${any ? "" : ": no data"}`}>
      <ChartHead title={title} sub={sub} series={series} />
      <div className="chart-plot" style={{ height }}>
        {any ? <span className="chart-max small faint">{format(high)}</span> : <span className="chart-empty small faint">Nothing in this period</span>}
        {any && low > 0 && <span className="chart-min small faint">{format(low)}</span>}
        <svg width="100%" height="100%" viewBox="0 0 100 100" preserveAspectRatio="none" aria-hidden>
          <line className="chart-grid" x1="0" x2="100" y1={y(high)} y2={y(high)} vectorEffect="non-scaling-stroke" />
          {series.map((s, j) =>
            runs(j).map((r, k) => <polyline key={`${j}-${k}`} className={`chart-line chart-tone-${s.tone}`} points={r.join(" ")} vectorEffect="non-scaling-stroke" />),
          )}
        </svg>
        {/* the points in HTML: round whatever the chart's width */}
        {points.map((p, i) =>
          series.map((s, j) =>
            p.values[j] == null ? null : (
              <span
                key={`${i}-${j}`}
                className={`dot chart-point${n > 20 ? " dense" : ""} chart-tone-${s.tone}`}
                style={{
                  left: `${x(i)}%`,
                  top: `${y(p.values[j] as number)}%`,
                }}
                title={`${p.label}\n${s.label}: ${format(p.values[j] as number)}`}
              />
            ),
          ),
        )}
      </div>
      <Axis points={points} />
    </figure>
  );
}

/** How many fall in each part, in the parts' own order (ages, sizes, stages): a grey bar each;
 *  the empty parts on one line under them. */
export function Distribution({
  title,
  rows,
  label,
  format = String,
}: {
  title?: ReactNode;
  rows: { label: ReactNode; key?: string; value: number }[];
  label: string;
  format?: (v: number) => string;
}) {
  const max = Math.max(1, ...rows.map((r) => r.value));
  const empty = rows.filter((r) => r.value === 0);
  return (
    <div className="distribution" aria-label={label} role="group">
      {title && <strong className="small">{title}</strong>}
      {rows
        .filter((r) => r.value > 0)
        .map((r, i) => (
          <div key={r.key ?? (typeof r.label === "string" ? r.label : i)} className="distribution-row small">
            <span className="distribution-label muted">{r.label}</span>
            <span className="distribution-bar">
              <i style={{ width: `${(r.value / max) * 100}%` }} />
            </span>
            <span className="mono distribution-value">{format(r.value)}</span>
          </div>
        ))}
      {empty.length > 0 && (
        <span className="small faint">
          {empty.length === rows.length ? "None" : `None ${empty.map((r) => (typeof r.label === "string" ? r.label.toLowerCase() : r.key)).join(", ")}`}
        </span>
      )}
    </div>
  );
}

/** When each step ran, on one time axis (a pipeline's jobs): a grey bar per step, its duration after it. */
export function Gantt({ rows, label, format }: { rows: { key: string; label: ReactNode; start: number; end: number }[]; label: string; format: (secs: number) => string }) {
  if (rows.length === 0) return null;
  const t0 = Math.min(...rows.map((r) => r.start));
  const span = Math.max(1, Math.max(...rows.map((r) => r.end)) - t0);
  return (
    <div className="distribution" aria-label={label} role="group">
      {rows.map((r) => (
        <div key={r.key} className="distribution-row small">
          <span className="distribution-label muted ellipsis">{r.label}</span>
          <span className="distribution-bar gantt-track">
            <i style={{ marginLeft: `${((r.start - t0) / span) * 100}%`, width: `${Math.max(0.5, ((r.end - r.start) / span) * 100)}%` }} />
          </span>
          <span className="mono distribution-value">{format((r.end - r.start) / 1000)}</span>
        </div>
      ))}
    </div>
  );
}

/** Moments on a time line from `from` to `to` (releases, deploys): a dot each, its name on hover. */
export function Timeline({ from, to, marks, label }: { from: Date; to: Date; marks: { at: Date; label: string; href?: string }[]; label: string }) {
  const span = Math.max(1, to.getTime() - from.getTime());
  const fmt = (d: Date) =>
    d.toLocaleDateString(undefined, {
      month: "short",
      day: "numeric",
      year: from.getFullYear() === to.getFullYear() ? undefined : "numeric",
    });
  return (
    <figure className="chart" aria-label={`${label}: ${marks.length}`}>
      <div className="chart-timeline">
        <span className="chart-timeline-line" />
        {marks.map((m) => {
          const left = `${Math.min(100, Math.max(0, ((m.at.getTime() - from.getTime()) / span) * 100))}%`;
          const tip = `${m.label} · ${m.at.toLocaleDateString()}`;
          return m.href ? (
            <Link key={m.label} className="dot chart-timeline-mark" to={m.href} style={{ left }} title={tip} aria-label={tip} />
          ) : (
            <span key={m.label} className="dot chart-timeline-mark" style={{ left }} title={tip} />
          );
        })}
      </div>
      <div className="chart-axis small faint">
        <span>{fmt(from)}</span>
        <span>{fmt(to)}</span>
      </div>
    </figure>
  );
}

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

/** How long jobs waited for a runner, by the tags they asked for (a project's CI, the admin overview). */
export function QueueTimes({ rows, label }: { rows: S["QueueTime"][]; label: string }) {
  return (
    <div className="analytics-table" role="table" aria-label={label}>
      {rows.map((x) => (
        <div className="item small" role="row" key={x.tags.join(",")}>
          <span className="grow" role="cell">
            {x.tags.length ? x.tags.map((t) => <Badge key={t}>{t}</Badge>) : <span className="muted">untagged</span>}
          </span>
          <span className="muted" role="cell">
            {x.wait.count} jobs · 95 % within {span(x.wait.p95)}
          </span>
          <span className="mono" role="cell">
            {span(x.wait.p50)}
          </span>
        </div>
      ))}
    </div>
  );
}
