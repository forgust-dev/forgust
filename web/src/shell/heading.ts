import { useSyncExternalStore } from "react";
import { useLocation } from "react-router-dom";

/*
 * Where one is going. A click changes the address at once; React Router draws its page in a transition,
 * behind the one on screen, which stays until the next has all it shows (shell/arrive.ts). What was
 * clicked does not wait for it: it reads the address itself.
 */

/** Told of each change of the address (a link, Back, a page that sends elsewhere). In a browser without
 *  it (before 2026), what was clicked answers as its page comes. */
function onAddress(then: () => void) {
  window.navigation?.addEventListener("currententrychange", then);
  return () => window.navigation?.removeEventListener("currententrychange", then);
}

/** As the browser writes it, whatever a link held (an accent, a space). */
const written = ({ pathname, search }: { pathname: string; search: string }) => new URL(window.location.origin + pathname + search);

/** Where a navigation is going, while the page left is still on screen; `another`: to another page, not
 *  to a choice made in this one (what follows the `?`). */
export function useGoing() {
  const at = written(useLocation());
  const to = useSyncExternalStore(onAddress, () => written(window.location).href);
  if (to === at.href) return null;
  const { pathname, search } = new URL(to);
  return { pathname, search, another: pathname !== at.pathname };
}

/** The address a menu's entries answer to: where a navigation goes, from the click on, else where
 *  the page is. */
export function useHeading() {
  const at = useLocation();
  return (useGoing() ?? at).pathname;
}
