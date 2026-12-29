import { useLayoutEffect, useRef } from "react";
import { useLocation, useNavigationType, type Location, type NavigationType } from "react-router-dom";

/** Brings a part of the page into view: it glides there, or is there at once for whoever asked
 *  their system for less motion. */
export function glideTo(el: Element | null | undefined, block: ScrollLogicalPosition = "start", inline?: ScrollLogicalPosition) {
  el?.scrollIntoView({ block, inline, behavior: window.matchMedia("(prefers-reduced-motion: reduce)").matches ? "auto" : "smooth" });
}

/** Pages that keep their own place as their address changes: the files beside their tree
 *  (`CodeLayout`), a job beside the others of its pipeline (`JobPage`). */
const OWN_PLACE = [/^(.+\/-\/)(?:tree|blob|blame)\//, /^(.+\/-\/)jobs\/\d+$/];
/** A page whose tabs have addresses of their own. */
const TABBED = [/^(.+\/-\/merge_requests\/\d+)(?:\/(?:commits|diffs))?$/, /^(.+\/-\/analytics)(?:\/\w+)?$/, /^(.+\/-\/environments)(?:\/stopped)?$/, /^\/(?:dashboard\/(?:projects|groups)|explore)$/];

const samePage = (pages: RegExp[], from: string, to: string) =>
  pages.some((page) => {
    const [a, b] = [page.exec(from), page.exec(to)];
    return !!a && !!b && a[1] === b[1];
  });

/** How far down the page the top bar goes. */
export const topbarHeight = () => parseFloat(getComputedStyle(document.documentElement).getPropertyValue("--topbar-h")) || 56;

/*
 * Where each page of this tab was read, by its entry in the history: Back, Forward and a reload find it
 * again. Kept by the site: the browser puts it back as soon as it can, on the page being left, then on
 * one not tall enough yet, and gives up.
 */
const KEPT = "forgust.places";
const places = new Map<string, number>();
try {
  for (const [key, y] of JSON.parse(sessionStorage.getItem(KEPT) ?? "[]") as [string, number][]) places.set(key, y);
} catch {
  /* nothing kept */
}
/** The tab's first page has no key of its own: its address, then. */
const entryOf = (l: Location) => (l.key === "default" ? l.pathname + l.search : l.key);
/** The page on screen. */
let here: string | undefined;
history.scrollRestoration = "manual";
/** Where the window is, as its last scroll said: asked of the window, the page just written would be
 *  laid out there and then, once more than it needs. */
let now = 0;
const keep = () => {
  now = Math.round(window.scrollY);
  if (here !== undefined) places.set(here, now);
};
window.addEventListener("scroll", keep, { passive: true });
window.addEventListener("pagehide", () => {
  // Safari leaves without telling of a scroll it has just made
  keep();
  try {
    sessionStorage.setItem(KEPT, JSON.stringify([...places].slice(-100)));
  } catch {
    /* no room, or not allowed: a reload opens at the top */
  }
});
/** This load is a reload, or came from the browser's Back or Forward: not an address opened anew. */
const again = (performance.getEntriesByType("navigation")[0] as PerformanceNavigationTiming | undefined)?.type !== "navigate";

const MOVES = ["wheel", "touchstart", "pointerdown", "keydown"] as const;

/** Takes the window to a place, again as the page grows when it came shorter than that, until whoever
 *  reads it moves (4 s at most). */
function backTo(y: number) {
  if (y === 0 && now === 0) return;
  const there = () => {
    window.scrollTo(0, y);
    return Math.abs(window.scrollY - y) < 2;
  };
  if (there()) return;
  const stop = () => {
    grows.disconnect();
    clearTimeout(late);
    for (const m of MOVES) window.removeEventListener(m, stop);
  };
  const grows = new ResizeObserver(() => {
    if (there()) stop();
  });
  const late = setTimeout(stop, 4000);
  for (const m of MOVES) window.addEventListener(m, stop, { passive: true });
  grows.observe(document.body);
  return stop;
}

/** Where the window goes as this page shows, `from` the one on screen (none: the app opens); nothing
 *  where it stays. */
function placeOf(at: Location, how: NavigationType, from: string | null): number | undefined {
  if (from === null) return again && !at.hash ? places.get(entryOf(at)) : undefined;
  if (how === "POP") return places.get(entryOf(at)) ?? (at.hash ? undefined : 0);
  if (from === at.pathname || at.hash || samePage(OWN_PLACE, from, at.pathname)) return undefined;
  const tabs = samePage(TABBED, from, at.pathname) ? document.querySelector("main .tabs") : null;
  return tabs ? window.scrollY + Math.min(0, tabs.getBoundingClientRect().top - topbarHeight()) : 0;
}

/** Where the window will be once the page being drawn shows. */
let ahead: number | undefined;
/** Where a list drawn by parts starts (`initialOffset`): it is drawn while the page left is still on
 *  screen, and takes the window back there as it shows. */
export const windowStart = () => ahead ?? window.scrollY;

/**
 * A page opens at its top, however far down the one before was read: one whose data was already
 * here took its place in a single frame, scroll included, and opened in its middle. A page's tabs
 * keep their place, and come back under the top bar once out of view. Not for an #anchor, which
 * brings its own place. Back, Forward and a reload find the place the page was read at.
 *
 * Drawn before the page, so that it is done before the page's own effects: a long diff or file reads
 * where the window is as it comes.
 */
export function PageTop() {
  const at = useLocation();
  const how = useNavigationType();
  const left = useRef<string | null>(null);
  const shown = useRef<string>(undefined);
  if (shown.current !== at.key) ahead = placeOf(at, how, left.current);
  useLayoutEffect(() => {
    const y = placeOf(at, how, left.current);
    left.current = at.pathname;
    shown.current = at.key;
    here = entryOf(at);
    ahead = undefined;
    return y === undefined ? undefined : backTo(y);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [at.key]);
  return null;
}
