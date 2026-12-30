/* What one looked at last in this browser, to say what is new since: a branch's commits, an issue's or a merge request's
 * activity. */
import { useEffect, useState } from "react";
import { readPref, usePref, writePref } from "./theme";

/** How far it went when somebody looked at it (a commit, a moment), and when that was. */
export type Visit = { head: string; at: number };
/** By what was looked at: this visit, and the one before. */
type Visits = Record<string, { now: Visit; was?: Visit }>;

/** Away for longer than this, one is back for a new visit. */
const AWAY = 3_600_000;
/** The visits kept in one list, the latest. */
const KEPT = 50;

/** The visit before the one that is going on at this moment. */
const before = (had: Visits[string] | undefined, at: number) => (had && at - had.now.at > AWAY ? had.now : had?.was);

/** How far it went at the last visit, in this browser: none the first time. `list` is where its visits are kept. Leaving
 *  and coming back is the same visit; an hour away, or a tab left for as long, begins another. */
export function useLastVisit(list: string, of: string): Visit | undefined {
  const [all] = usePref<Visits>(list, {});
  // as it will be once this visit is kept (useLooked): said from the first draw on
  const [came] = useState(Date.now);
  return before(all[of], came);
}

/** Keeps that it is looked at, as far as it goes now, for as long as it is. */
export function useLooked(list: string, of: string, head: string | undefined) {
  useEffect(() => {
    if (!head) return;
    const look = () => {
      const had = readPref<Visits>(list, {});
      const now = { head, at: Date.now() };
      const next: Visits = { ...had, [of]: { now, was: before(had[of], now.at) } };
      const kept = Object.entries(next).sort(([, a], [, b]) => b.now.at - a.now.at);
      writePref(list, Object.fromEntries(kept.slice(0, KEPT)));
    };
    const looked = () => document.visibilityState === "visible" && look();
    looked();
    const timer = window.setInterval(looked, 60_000);
    // back to it (a new visit, perhaps), or on the way out: it was looked at until now
    document.addEventListener("visibilitychange", look);
    window.addEventListener("pagehide", look);
    return () => {
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", look);
      window.removeEventListener("pagehide", look);
    };
  }, [list, of, head]);
}
