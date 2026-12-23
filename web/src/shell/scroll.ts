import { useLayoutEffect, useRef } from "react";
import { useLocation, useNavigationType } from "react-router-dom";

/** Brings a part of the page into view: it glides there, or is there at once for whoever asked
 *  their system for less motion. */
export function glideTo(el: Element | null | undefined, block: ScrollLogicalPosition = "start") {
  el?.scrollIntoView({ block, behavior: window.matchMedia("(prefers-reduced-motion: reduce)").matches ? "auto" : "smooth" });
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

/**
 * A page opens at its top, however far down the one before was read: one whose data was already
 * here took its place in a single frame, scroll included, and opened in its middle. A page's tabs
 * keep their place, and come back under the top bar once out of view. Not for an #anchor, which
 * brings its own place, nor for back and forward, where the browser's place is the right one.
 */
export function usePageTop() {
  const { pathname, hash } = useLocation();
  const how = useNavigationType();
  const left = useRef(pathname);
  useLayoutEffect(() => {
    const from = left.current;
    left.current = pathname;
    if (from === pathname || hash || how === "POP" || samePage(OWN_PLACE, from, pathname)) return;
    const tabs = samePage(TABBED, from, pathname) ? document.querySelector("main .tabs") : null;
    if (tabs) window.scrollBy(0, Math.min(0, tabs.getBoundingClientRect().top - topbarHeight()));
    else window.scrollTo(0, 0);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [pathname]);
}
