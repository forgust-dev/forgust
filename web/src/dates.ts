/** Days as the reader counts them: in their own time zone. */

/** Local `YYYY-MM-DD` of a date (today by default). */
export function localIso(d = new Date()) {
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
}

/** Days from today to a date (`YYYY-MM-DD`): negative once past. */
export function daysUntil(d: string) {
  const [y, m, dd] = d.split("-").map(Number);
  const today = new Date();
  today.setHours(0, 0, 0, 0);
  return Math.round((new Date(y, m - 1, dd).getTime() - today.getTime()) / 86_400_000);
}

/**
 * Of a list of open milestones, the one due first that still has work in it (`left`), late ones
 * too: a late milestone never hides behind the next; when none has work left, the one due first
 * (it can be closed). None without dates. The menu's note, the Milestones page and the Overview
 * all pick with it.
 */
export function nextDue<T extends { due_date?: string | null }>(list: T[], left: (m: T) => number): T | undefined {
  const dated = list.filter((m) => m.due_date).sort((a, b) => a.due_date!.localeCompare(b.due_date!));
  return dated.find((m) => left(m) > 0) ?? dated[0];
}

/** An open milestone with nothing left in it, and something done or its date past: it can be
 *  closed, it is not late. */
export function closable(due: string | null | undefined, left: number, done: number) {
  return left === 0 && (done > 0 || (!!due && daysUntil(due) < 0));
}
