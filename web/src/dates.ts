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
 * Of a list of milestones, the one due next: the nearest still to come, or when all are past due
 * the latest of them, not a long forgotten one. None without dates. The menu's note and the
 * Overview both pick with it.
 */
export function nextDue<T extends { due_date?: string | null }>(list: T[]): T | undefined {
  const dated = list.filter((m) => m.due_date).sort((a, b) => a.due_date!.localeCompare(b.due_date!));
  return dated.find((m) => daysUntil(m.due_date!) >= 0) ?? dated.at(-1);
}
