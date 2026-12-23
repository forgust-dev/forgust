import { createContext, useContext, useLayoutEffect } from "react";
import { useLocation } from "react-router-dom";

/*
 * A page arrives whole. From the click, the page left stays on screen, as it was, until the one it
 * leads to has all it shows: not an empty page, then a part of it, then the rest pushing it down. For
 * as long as a loader waits before it shows (SPINNER_DELAY), no longer: past that, the page comes with
 * its loaders. React Router draws it in a React transition, behind the one on screen, and React waits
 * for what suspends.
 *
 * Nothing to do in a page: `useQuery` (api/query.ts) asks for what a page on its way shows as it
 * renders, and `Whole`, after it, waits. What is slow and changes nothing else on the page is left out
 * of the wait by its query (`meta: { later: true }`).
 *
 * A choice made in a page (a filter, what follows the `?`) is not another page: it is there at once,
 * and the list it is about stays until the next one comes (`keepPreviousData`).
 */

/** How long a wait goes unmarked: a page that comes sooner never shows a loader. */
export const SPINNER_DELAY = 400;

/** The address whose page is on screen; none while the app opens. */
let shown: { key: string; pathname: string } | undefined;
/** The one on its way: what its page asked for, until when it may be waited for, and whether that is past. */
let going: { key: string; asked: Promise<unknown>[]; end: Promise<void>; over: boolean } | undefined;

/** Whether the page being drawn is on its way: not when the app opens (no page to keep), nor once it is
 *  here (what it asks for then is its own to show). */
export function useArriving() {
  const { pathname } = useLocation();
  return !!shown && shown.pathname !== pathname;
}

/** The page being drawn, if it is one on its way that can still wait. */
function useOnItsWay() {
  const { key } = useLocation();
  if (!useArriving()) return null;
  if (going?.key !== key) {
    const g = { key, asked: [], end: Promise.resolve(), over: false };
    g.end = new Promise((done) => {
      window.setTimeout(() => {
        g.over = true;
        done();
      }, SPINNER_DELAY);
    });
    going = g;
  }
  return going.over ? null : going;
}

/** Whether the page on screen is being left, the next one on its way: the address, which a click changes
 *  at once, is no longer its own. Or the app only opens: nothing on screen would be lost with a page
 *  loaded anew. */
export const isLeaving = () => !shown || new URL(window.location.origin + shown.pathname).pathname !== window.location.pathname;

/** What a page being left does, once, only if it stays after all: Back before the next one is here, whose
 *  coming is no such thing (React has not let go of the page left yet). */
const staying = new Set<() => void>();
export function ifItStays(then: () => void) {
  staying.add(then);
  return () => void staying.delete(then);
}
function stays() {
  if (isLeaving()) return;
  const all = [...staying];
  staying.clear();
  for (const then of all) then();
}
window.addEventListener("popstate", stays);

/** For an effect of a page that changes the address by itself (a search, once the typing settles): does it,
 *  but in a page being left, which it would bring back; there, only if it stays. */
export function unlessLeft(then: () => void) {
  if (isLeaving()) return ifItStays(then);
  then();
}

/** Set around the pages (main.tsx): the frame around them (its menus, the bell, Ctrl+K) goes on. */
export const InPage = createContext(false);

/** Whether this is drawn in a page being left: it stays as it was until the next one is here. */
export function useLeft() {
  const { pathname } = useLocation();
  return useContext(InPage) && shown?.pathname === pathname && isLeaving();
}

/** For a page on its way, what makes it wait for one more thing; else `null`. */
export function useAsk(): ((what: Promise<unknown>) => void) | null {
  const g = useOnItsWay();
  return g && ((what) => void g.asked.push(what));
}

/** How long after its first answer a page is drawn again, those close behind taken with it (ms); where
 *  a draw takes longer than that (a slow machine), as long as the last one took. */
const TOGETHER = 16;
/** When the page being drawn was begun. */
let begun = 0;

/** Drawn after a page, once all of it has been gone through: holds it back until what it asked for is
 *  here. It is drawn again as the answers come, not once the last one is here: with the first (the
 *  merge request), it asks for more (its comments). Outside the page's `Suspense`: React draws a Back
 *  at once, to be there before the next frame, and shows the fallback of what is not ready inside one.
 *
 *  A promise thrown as one draws makes React wait: TanStack Query's `useSuspenseQuery` does the same.
 *  React keeps it for such libraries and does not document it: here only, and e2e/arrive.spec.ts fails
 *  the day it changes. */
export function Whole() {
  const g = useOnItsWay();
  if (g?.asked.length) {
    const asked = g.asked.splice(0);
    const wait = Math.max(TOGETHER, performance.now() - begun);
    const some = Promise.race(asked).then(() => new Promise((done) => window.setTimeout(done, wait)));
    throw Promise.race([Promise.allSettled(asked), some, g.end]);
  }
  return null;
}

/** Called by the app as it draws a page: when it began, then that it is on screen. */
export function useArrived() {
  const { key, pathname } = useLocation();
  begun = performance.now();
  useLayoutEffect(() => {
    const same = shown?.pathname === pathname;
    shown = { key, pathname };
    going = undefined;
    // its own address asked for again (a link to it) while it was being left
    if (same) stays();
  }, [key, pathname]);
}
