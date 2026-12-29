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

/** Whether the menu is a bar at the bottom, no sidebar (Phone.tsx; styles.css: 900 px and less). */
export const useNarrow = () => useMedia("(max-width: 900px)");

/** Whether a page's two columns are one (styles.css: 1000 px and less). */
export const useOneColumn = () => useMedia("(max-width: 1000px)");
