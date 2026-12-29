import { useEffect, useState, useSyncExternalStore } from "react";
import { Link } from "react-router-dom";
import { CheckCircle2, ChevronsRight, CircleDashed, CircleSlash, Clock, Loader2, PauseCircle, PlayCircle, TriangleAlert, XCircle } from "lucide-react";
import i18next from "i18next";
import { useTranslation } from "react-i18next";
import { serverNow } from "../../../api/client";

/** A status in the language chosen; one not in the catalogs reads as-is. */
export const statusWord = (status: string, allowFailure?: boolean) =>
  i18next.t(`status.${(status === "failed" && allowFailure ? "failed_allowed" : status) as "success"}`, { defaultValue: status });

/** What started a pipeline; one not in the catalogs reads as-is. */
export const sourceWord = (source: string) => i18next.t(`source.${source as "push"}`, { defaultValue: source });

/** One icon per CI status; color comes from `.st-<status>`. */
export function StatusIcon({ status, size = 16, allowFailure }: { status: string; size?: number; allowFailure?: boolean }) {
  useTranslation(); // statusWord, again as the language changes
  const word = statusWord(status, allowFailure);
  const p = { size, "aria-hidden": true } as const;
  const icon = (() => {
    switch (status) {
      case "success":
        return <CheckCircle2 {...p} />;
      case "failed":
        return allowFailure ? <TriangleAlert {...p} /> : <XCircle {...p} />;
      case "running":
      case "canceling":
        return <Loader2 {...p} className="spin" />;
      case "pending":
      case "preparing":
      case "waiting_for_resource":
        return <Clock {...p} />;
      case "canceled":
        return <CircleSlash {...p} />;
      case "skipped":
        return <ChevronsRight {...p} />;
      case "manual":
        return <PlayCircle {...p} />;
      case "scheduled":
        return <PauseCircle {...p} />;
      default:
        return <CircleDashed {...p} />;
    }
  })();
  const cls = status === "failed" && allowFailure ? "warn" : status;
  return (
    <span className={`st st-${cls}`} title={word} role="img" aria-label={word}>
      {icon}
    </span>
  );
}

export function StatusBadge({ status, to }: { status: string; to?: string }) {
  useTranslation();
  const label = statusWord(status);
  const inner = (
    <>
      <StatusIcon status={status} size={13} />
      {label[0].toUpperCase() + label.slice(1)}
    </>
  );
  return to ? (
    <Link to={to} className={`status-badge st-${status}`}>
      {inner}
    </Link>
  ) : (
    <span className={`status-badge st-${status}`}>{inner}</span>
  );
}

/** A pipeline's columns, one status each. */
export function MiniPipeline({ columns, to }: { columns: string[]; to?: string }) {
  return (
    <span className="mini-pipeline">
      {columns.map((st, i) => (
        <span key={i} className="row" style={{ gap: 2 }}>
          {i > 0 && <span className="mini-sep" />}
          {to ? (
            <Link to={to} className="mini-column" title={statusWord(st)}>
              <StatusIcon status={st} size={17} />
            </Link>
          ) : (
            <span className="mini-column" title={statusWord(st)}>
              <StatusIcon status={st} size={17} />
            </span>
          )}
        </span>
      ))}
    </span>
  );
}

export function duration(secs?: number | null): string {
  if (secs == null) return "";
  const s = Math.max(0, Math.round(secs));
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m ${s % 60}s`;
  const h = Math.floor(m / 60);
  if (h < 24) return `${h}h ${m % 60}m`;
  // past a day, in days: "14d 2h", not "338h 25m"
  const days = new Intl.NumberFormat(i18next.language, { style: "unit", unit: "day", unitDisplay: "narrow", useGrouping: false });
  return `${days.format(Math.floor(h / 24))} ${h % 24}h`;
}

/** Finished jobs that can run again. */
export const RETRYABLE = ["success", "failed", "canceled"];
export const isActive = (s: string) => ["pending", "running", "canceling", "preparing", "waiting_for_resource"].includes(s);

// One timer for the page, just after each of the server's seconds; none while nothing runs.
const counters = new Set<() => void>();
let timer: number | undefined;
function nextSecond() {
  timer = window.setTimeout(() => {
    nextSecond();
    for (const count of counters) count();
  }, 1020 - (serverNow() % 1000));
}
function everySecond(count: () => void) {
  counters.add(count);
  if (timer === undefined) nextSecond();
  return () => {
    counters.delete(count);
    if (counters.size > 0) return;
    window.clearTimeout(timer);
    timer = undefined;
  };
}
const never = () => () => {};

/** The server's time in whole seconds, each second while something is `live`; 0 when nothing is. */
export const useNow = (live: boolean) => useSyncExternalStore(live ? everySecond : never, () => (live ? Math.floor(serverNow() / 1000) : 0));

/** The time, again each minute: a page left open goes from a day to the next. */
export function useMinute() {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    const timer = window.setTimeout(() => setNow(Date.now()), 60_050 - (Date.now() % 60_000));
    return () => window.clearTimeout(timer);
  }, [now]);
  return now;
}

/**
 * A pipeline or a job, timed: `duration` is what the server had counted when it answered. A job
 * counts from its start; a pipeline from `counts_from`, which leaves out the hours before a job
 * was retried or started by hand, and is null while nothing runs.
 */
type Timed = { status: string; started_at?: string | null; counts_from?: string | null; duration?: number | null };
const countsFrom = (x: Timed) => (isActive(x.status) ? (x.counts_from === undefined ? x.started_at : x.counts_from) : null);

/** How long it ran, or several added up; while one is still going, it counts up by itself. */
export function Lasted({ of }: { of: Timed | Timed[] }) {
  const all = [of].flat();
  const now = useNow(all.some((x) => countsFrom(x) != null));
  const secs = all.reduce((t, x) => {
    const from = countsFrom(x);
    // `now` is a whole second, the one before: never less than the server had counted
    return t + Math.max(x.duration ?? 0, from != null ? now - Date.parse(from) / 1000 : 0);
  }, 0);
  return <>{duration(secs)}</>;
}
