import { useEffect, useState } from "react";

/** Whether a media query holds, read again as the window changes. */
export function useMedia(query: string): boolean {
  const [on, setOn] = useState(() => matchMedia(query).matches);
  useEffect(() => {
    const m = matchMedia(query);
    const change = () => setOn(m.matches);
    m.addEventListener("change", change);
    return () => m.removeEventListener("change", change);
  }, [query]);
  return on;
}

/** Whether the sidebar is a drawer, opened by ☰, and a page's columns are one (styles.css: 900 px
 *  and less). */
export const useNarrow = () => useMedia("(max-width: 900px)");
