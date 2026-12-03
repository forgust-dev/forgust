import { useId, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { Link } from "react-router-dom";
import { Area, Bar, BarChart, CartesianGrid, ComposedChart, Line, Tooltip, XAxis, YAxis, type BarShapeProps, type DotItemDotProps, type TooltipIndex } from "recharts";
import { bytes, type S } from "../api/client";
import { Badge } from "./ui";
import { span } from "./numbers";

export { day, percent, points, span } from "./numbers";

/* The site's charts. Columns and lines are drawn by Recharts (about 450 kB): only pages loaded
 * on their own import this file, and the Overview, in the main bundle, loads it as a chunk
 * (`numbers.ts` writes the numbers without it). Breakdowns, a pipeline's jobs and moments in
 * time stay rows in HTML, their names often links.
 *
 * A series takes the tone of what it counts (opened green, merged violet, closed grey); text
 * keeps the text's colors. Each step's values show in one tip, on hover, on a tap and with the
 * arrow keys once the chart has focus; each chart has a sentence for screen readers. Nothing
 * moves as the data changes. Shown on the `/-/ui` page. */

/** What a series counts, as a tone: its color is the color of that state. */
export type SeriesTone = "ok" | "danger" | "warn" | "info" | "merged" | "neutral";
export type Series = { label: string; tone: SeriesTone };
/** One step of the x axis (a week, a day): its name and a value per series (`null`: none);
 *  `note`, what else its tip says of it ("3 people"). */
export type Point = { label: string; values: (number | null)[]; note?: string };

/** The marks' color of each tone (the legend and the tips use `.chart-tone-*`). */
const COLOR: Record<SeriesTone, string> = {
  ok: "var(--ok)",
  danger: "var(--danger)",
  warn: "var(--warn)",
  info: "var(--info)",
  merged: "var(--merged)",
  neutral: "var(--chart-other)",
};

/** The x axis' band under the plot, for its names. */
const AXIS = 22;
/** The card's color between two stacked parts. */
const GAP = 2;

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

/** A plot with nothing to draw: its place kept, and why it is empty. */
function Empty({ height }: { height: number }) {
  return (
    <div className="chart-empty" style={{ height }}>
      <span className="small faint">Nothing in this period</span>
    </div>
  );
}

/** What the numbers of an axis are: counts and percentages, durations (seconds), sizes (bytes). */
type Kind = "number" | "time" | "bytes";
const kindOf = (format: (v: number) => string): Kind => (format === span ? "time" : format === bytes ? "bytes" : "number");

/** The steps of a duration axis, in seconds: whole seconds, minutes, hours, days, then whole weeks
 *  (past a week `span` writes weeks and months, which days such as 5 or 30 would not be on). */
const WEEK = 604800;
const TIME_STEPS = [1, 2, 5, 10, 15, 30, 60, 120, 300, 600, 900, 1800, 3600, 7200, 10800, 21600, 43200, 86400, 172800, WEEK, 2 * WEEK, 4 * WEEK];

/** A round step of at least `raw`: 1, 2, 2.5 or 5 times a power of ten of `unit` (2.5 not for whole
 *  numbers, nor under 1: 0.25 takes two decimals, and the formats write one). */
function roundStep(raw: number, unit: number, whole: boolean) {
  const r = raw / unit;
  if (whole && r <= 1) return unit;
  const p = 10 ** Math.floor(Math.log10(r));
  const f = r / p;
  const m = f <= 1 ? 1 : f <= 2 ? 2 : f <= 2.5 && p >= (whole ? 10 : 1) ? 2.5 : f <= 5 ? 5 : 10;
  return m * p * unit;
}

/** A step for about three spaces between `lo` and `hi`, round in the axis' unit. */
function stepFor(lo: number, hi: number, kind: Kind, whole: boolean) {
  // nothing but zeros: one of the unit
  const raw = hi > lo ? (hi - lo) / 3 : 1;
  if (kind === "time") return TIME_STEPS.find((s) => s >= raw) ?? roundStep(raw, WEEK, true);
  if (kind === "bytes") {
    const unit = 1024 ** Math.max(0, Math.floor(Math.log(Math.max(1, hi)) / Math.log(1024)));
    return roundStep(raw, unit, unit === 1);
  }
  return roundStep(raw, 1, whole);
}

/**
 * The value axis: from zero (counts, durations) or around the values (a percentage that moves
 * little), to a round step past the highest, `top` at most (100 for a percentage).
 */
function scale(values: number[], kind: Kind, fromZero: boolean, top?: number): { domain: [number, number]; ticks: number[] } {
  const high = Math.max(...values);
  const low = Math.min(...values);
  const whole = values.every(Number.isInteger);
  let lo = 0;
  let hi = high;
  if (!fromZero) {
    const pad = high > low ? (high - low) * 0.2 : Math.max(Math.abs(high) * 0.02, 0.5);
    lo = Math.max(0, low - pad);
    hi = high + pad;
  }
  const step = stepFor(lo, hi, kind, whole);
  lo = Math.floor(lo / step) * step;
  hi = Math.max(lo + step, Math.ceil(hi / step) * step);
  if (top != null && hi > top) hi = Math.max(top, lo + step);
  const ticks: number[] = [];
  for (let i = 0; lo + i * step <= hi + step / 1e6; i++) ticks.push(Number((lo + i * step).toFixed(9)));
  return { domain: [lo, hi], ticks };
}

/** An axis' value: round, so without a trailing ".0" ("5 KB", not "5.0 KB"); a duration of whole
 *  weeks in weeks ("8 weeks", where `span` would round 60 days to "9 weeks" or "2 months"). */
const tick = (format: (v: number) => string) => (v: number) =>
  v === 0 ? "0" : format === span && v >= 2 * WEEK && v % WEEK === 0 ? `${v / WEEK} weeks` : format(v).replace(/(\d)\.0(?!\d)/, "$1");

/** The axes' common settings: names and values in the faint text, a line under the plot only;
 *  the steps' names evenly spaced, the latest always there. */
function Axes({ values, format, fromZero = true, top, line }: { values: number[]; format: (v: number) => string; fromZero?: boolean; top?: number; line?: boolean }) {
  const s = scale(values, kindOf(format), fromZero, top);
  return (
    <>
      <CartesianGrid vertical={false} />
      <XAxis
        dataKey="label"
        height={AXIS}
        tickLine={false}
        tickMargin={6}
        interval="equidistantPreserveEnd"
        minTickGap={16}
        {...(line ? { scale: "point" as const, padding: { left: 6, right: 6 } } : {})}
      />
      <YAxis width="auto" domain={s.domain} ticks={s.ticks} axisLine={false} tickLine={false} tickMargin={6} tickFormatter={tick(format)} />
    </>
  );
}

/** A step's tip: its name (and a stack's total), then each series' value, the value first. */
function Tip({
  index,
  points,
  series,
  format,
  per,
  stacked,
}: {
  index?: TooltipIndex;
  points: Point[];
  series: Series[];
  format: (v: number) => string;
  per?: "week";
  stacked?: boolean;
}) {
  const p = index == null ? undefined : points[Number(index)];
  if (!p) return null;
  return (
    <div className="chart-tip">
      <div className="chart-tip-head">
        <span>{per === "week" ? `Week of ${p.label}` : p.label}</span>
        {stacked && series.length > 1 && <strong>{format(p.values.reduce<number>((a, v) => a + (v ?? 0), 0))}</strong>}
      </div>
      {series.map((s, j) => (
        <div key={s.label} className="chart-tip-row">
          <i className={`dot chart-tone-${s.tone}`} aria-hidden />
          <strong>{p.values[j] == null ? "–" : format(p.values[j] as number)}</strong>
          <span>{s.label}</span>
        </div>
      ))}
      {p.note && <div className="chart-tip-note">{p.note}</div>}
    </div>
  );
}

/**
 * The tip's settings: in front, as it is (no motion), always whole inside the chart's width, and
 * above the pointer: never under a finger, over the axis' names or behind a phone's bottom bar.
 * A step without any value still has its tip ("–"), so that the arrow keys say every step.
 */
function tip(content: (index?: TooltipIndex) => ReactNode, cursor: object) {
  return (
    <Tooltip
      content={(p) => content(p.activeIndex)}
      cursor={cursor}
      isAnimationActive={false}
      filterNull={false}
      offset={14}
      allowEscapeViewBox={{ x: false, y: true }}
      reverseDirection={{ x: false, y: true }}
      wrapperStyle={{ zIndex: 5, outline: "none" }}
    />
  );
}

/**
 * A plot's size on whole screen pixels: its box's width (measured, and again as it changes) and
 * its height, each rounded down to a screen pixel; `d` is screen pixels to a CSS pixel. At 125 or
 * 150 % a browser puts an svg between two screen pixels onto whole ones, stretching its drawing a
 * hair, the columns' sides with it; on whole pixels Recharts draws at scale 1, and what is set on
 * whole pixels inside (`snap`) stays sharp. Measured before the screen shows the chart.
 */
type Size = { width: number; height: number; d: number };

function usePlotSize(height: number) {
  const box = useRef<HTMLDivElement>(null);
  const [size, setSize] = useState<Size | null>(null);
  useLayoutEffect(() => {
    const el = box.current;
    if (!el) return;
    const measure = () => {
      const d = window.devicePixelRatio || 1;
      // a hair over: 538.4 × 1.25 is 673 screen pixels, which floats write 672.999…
      const whole = (v: number) => Math.floor(v * d + 0.01) / d;
      const next = { width: whole(el.getBoundingClientRect().width), height: whole(height), d };
      setSize((old) => (old && old.width === next.width && old.height === next.height && old.d === d ? old : next));
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    // the browser's zoom changes the screen pixels a CSS pixel takes
    window.addEventListener("resize", measure);
    return () => {
      observer.disconnect();
      window.removeEventListener("resize", measure);
    };
  }, [height]);
  return [box, size] as const;
}

/** A coordinate of the drawing on the nearest screen pixel's edge. */
const snap = (v: number, d: number) => Math.round(v * d) / d;

/**
 * A column on whole screen pixels, so that its sides and the gaps stay sharp and even at 125 or
 * 150 %: its left side, its width (the same for every column), its top and its foot; `gap` leaves
 * the card's color under it, `round` rounds its upper corners.
 */
function column(d: number, x: number, y: number, width: number, height: number, gap: boolean, round: boolean) {
  const left = snap(x, d);
  const w = Math.max(1, Math.round(width * d)) / d;
  const foot = snap(y + height, d) - (gap ? Math.round(GAP * d) / d : 0);
  // a value too small for its pixels (1 failed among 300 passed) still shows: a screen pixel at least
  const top = height > 0 ? Math.min(snap(y, d), foot - 1 / d) : snap(y, d);
  const h = foot - top;
  if (!(h > 0)) return null;
  if (!round) return `M${left},${top}h${w}v${h}h${-w}Z`;
  const r = Math.min(4, w / 2, h);
  return `M${left},${top + h}V${top + r}Q${left},${top} ${left + r},${top}H${left + w - r}Q${left + w},${top} ${left + w},${top + r}V${top + h}Z`;
}

/** A series' column, side by side with the others': its top rounded. */
function single(px: number) {
  return function Single(props: BarShapeProps) {
    const d = column(px, props.x, props.y, props.width, props.height, false, true);
    return d && <path d={d} fill={props.fill} />;
  };
}

/** A stacked part: the card's color between it and the part under it; the top part rounded. */
function part(px: number, j: number) {
  return function Part(props: BarShapeProps) {
    const values = (props.payload as Point).values;
    const under = values.slice(0, j).some((v) => (v ?? 0) > 0);
    const over = values.slice(j + 1).some((v) => (v ?? 0) > 0);
    const d = column(px, props.x, props.y, props.width, props.height, under, !over);
    return d && <path d={d} fill={props.fill} />;
  };
}

/** Columns per step: the series side by side, or stacked when they are the parts of a whole
 *  (pipelines by outcome). Without axes, a strip of columns in a card (the Overview's). */
export function ColumnChart({
  title,
  sub,
  series,
  points,
  format = String,
  height = 120,
  stacked = false,
  per,
  axes = true,
  ends,
}: {
  title: ReactNode;
  sub?: ReactNode;
  series: Series[];
  points: Point[];
  format?: (v: number) => string;
  /** The plot's height, the axis' names under it. */
  height?: number;
  stacked?: boolean;
  /** Each step is a week (its tip says "Week of Nov 24"). */
  per?: "week";
  axes?: boolean;
  /** Without axes, what its first and last steps are, under the strip (as a timeline's). */
  ends?: [ReactNode, ReactNode];
}) {
  const said = series.map((s, j) => `${s.label} ${points.reduce((a, p) => a + (p.values[j] ?? 0), 0)}`).join(", ");
  const heights = stacked ? points.map((p) => p.values.reduce<number>((a, v) => a + (v ?? 0), 0)) : points.flatMap((p) => p.values.map((v) => v ?? 0));
  const full = height + (axes ? AXIS : 0);
  const [box, size] = usePlotSize(full);
  return (
    <figure className="chart" aria-label={`${typeof title === "string" ? title : "Chart"}: ${said}`}>
      <ChartHead title={title} sub={sub} series={series} />
      <div ref={box} style={{ height: full }}>
        {Math.max(0, ...heights) === 0 ? (
          <Empty height={full} />
        ) : (
          size && (
            <BarChart
              className="chart-plot"
              data={points}
              width={size.width}
              height={size.height}
              margin={{ top: axes ? 6 : 0, right: axes ? 2 : 0, bottom: 0, left: 0 }}
              barCategoryGap="20%"
              barGap={GAP}
              maxBarSize={24}
              aria-label="The values, with the arrow keys"
            >
              {axes ? <Axes values={heights} format={format} /> : <YAxis hide domain={[0, "dataMax"]} />}
              {/* a strip without axes keeps the line under it: a week without a column still shows */}
              {!axes && <XAxis dataKey="label" height={1} tick={false} tickLine={false} />}
              {tip((i) => <Tip index={i} points={points} series={series} format={format} per={per} stacked={stacked} />, { fill: "var(--bg-hover)", stroke: "none" })}
              {series.map((s, j) => (
                <Bar
                  key={s.label}
                  dataKey={(p: Point) => p.values[j] ?? 0}
                  name={s.label}
                  fill={COLOR[s.tone]}
                  isAnimationActive={false}
                  {...(stacked ? { stackId: "all", shape: part(size.d, j) } : { shape: single(size.d) })}
                />
              ))}
            </BarChart>
          )
        )}
      </div>
      {!axes && ends && (
        <div className="chart-axis small faint">
          <span>{ends[0]}</span>
          <span>{ends[1]}</span>
        </div>
      )}
    </figure>
  );
}

/** The 8 px dot of a point, ringed with the card's color where it crosses a line; centered on a
 *  screen pixel's corner (`px`: screen pixels to a CSS pixel), as round at 125 or 150 % as at 100. */
function Marker({ cx, cy, color, px }: { cx?: number; cy?: number; color: string; px: number }) {
  if (cx == null || cy == null) return null;
  const x = snap(cx, px);
  const y = snap(cy, px);
  return (
    <g>
      <circle cx={x} cy={y} r={6} fill="var(--bg)" />
      <circle cx={x} cy={y} r={4} fill={color} />
    </g>
  );
}

/** A line per series; a step without a value breaks the line, and a value alone between two
 *  steps without one is a dot. A single series from zero gets a wash of its tone under it. */
export function LineChart({
  title,
  sub,
  series,
  points,
  format = String,
  height = 120,
  fromZero = true,
  top,
  per,
}: {
  title: ReactNode;
  sub?: ReactNode;
  series: Series[];
  points: Point[];
  format?: (v: number) => string;
  /** The plot's height, the axis' names under it. */
  height?: number;
  /** Start the axis at zero (durations, counts), or a little under the lowest value (a percentage that moves little). */
  fromZero?: boolean;
  /** The highest the values can be (100 for a percentage): the axis stops there. */
  top?: number;
  /** Each step is a week (its tip says "Week of Nov 24"). */
  per?: "week";
}) {
  const wash = `chart-wash-${useId().replace(/[^a-zA-Z0-9_-]/g, "")}`;
  const values = points.flatMap((p) => p.values.filter((v): v is number => v != null));
  const washed = series.length === 1 && fromZero;
  const full = height + AXIS;
  const [box, size] = usePlotSize(full);
  const px = size?.d ?? 1;
  /** A value alone, between two steps without one: no line reaches it. */
  const alone = (j: number) =>
    function Alone(props: DotItemDotProps) {
      const i = props.index;
      return points[i]?.values[j] != null && points[i - 1]?.values[j] == null && points[i + 1]?.values[j] == null ? (
        <Marker key={i} cx={props.cx} cy={props.cy} color={COLOR[series[j].tone]} px={px} />
      ) : null;
    };
  return (
    <figure className="chart" aria-label={`${typeof title === "string" ? title : "Chart"}${values.length ? "" : ": no data"}`}>
      <ChartHead title={title} sub={sub} series={series} />
      <div ref={box} style={{ height: full }}>
        {values.length === 0 ? (
          <Empty height={full} />
        ) : (
          size && (
            <ComposedChart
              className="chart-plot"
              data={points}
              width={size.width}
              height={size.height}
              margin={{ top: 6, right: 2, bottom: 0, left: 0 }}
              aria-label="The values, with the arrow keys"
            >
              {washed && (
                <defs>
                  <linearGradient id={wash} x1="0" y1="0" x2="0" y2="1">
                    <stop offset="0" stopColor={COLOR[series[0].tone]} stopOpacity={0.16} />
                    <stop offset="1" stopColor={COLOR[series[0].tone]} stopOpacity={0.02} />
                  </linearGradient>
                </defs>
              )}
              <Axes values={values} format={format} fromZero={fromZero} top={top} line />
              {tip((i) => <Tip index={i} points={points} series={series} format={format} per={per} />, { stroke: "var(--border-strong)", strokeWidth: 1 })}
              {washed && (
                <Area
                  type="monotone"
                  dataKey={(p: Point) => p.values[0]}
                  stroke="none"
                  fill={`url(#${wash})`}
                  isAnimationActive={false}
                  activeDot={false}
                  tooltipType="none"
                />
              )}
              {series.map((s, j) => (
                <Line
                  key={s.label}
                  type="monotone"
                  dataKey={(p: Point) => p.values[j]}
                  name={s.label}
                  stroke={COLOR[s.tone]}
                  strokeWidth={2}
                  dot={alone(j)}
                  activeDot={(p) => <Marker cx={p.cx} cy={p.cy} color={COLOR[s.tone]} px={px} />}
                  isAnimationActive={false}
                />
              ))}
            </ComposedChart>
          )
        )}
      </div>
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
