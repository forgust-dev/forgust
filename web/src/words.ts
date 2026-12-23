/* Moments, dates and sizes in the language chosen (i18n.ts), for the pages that are translated.
 * The others keep `timeAgo` and `bytes` (api/client.ts), in English as the rest of what they say.
 * A component that calls these also calls `useTranslation`: it renders again as the language changes. */
import i18next from "i18next";
import { bytes } from "./api/client";

/** The reader's own form of the language chosen (en-GB, fr-CA), when their browser names one. */
function locale(): string {
  const lng = i18next.language;
  return navigator.languages.find((l) => l === lng || l.startsWith(`${lng}-`)) ?? lng;
}

const UNITS: [number, Intl.RelativeTimeFormatUnit][] = [
  [86400 * 365, "year"],
  [86400 * 30, "month"],
  [86400, "day"],
  [3600, "hour"],
  [60, "minute"],
];

/** How long ago: "just now", "3 minutes ago", "il y a 3 minutes". */
export function ago(ts: string): string {
  const s = (Date.now() - Date.parse(ts)) / 1000;
  const unit = UNITS.find(([size]) => s >= size);
  if (!unit) return i18next.t("just_now");
  // the number and its unit on one line: "19 days" never breaks after 19
  return new Intl.RelativeTimeFormat(i18next.language).format(-Math.floor(s / unit[0]), unit[1]).replace(/(\d) /, "$1\u00a0");
}

/** A day, or a part of it, as the reader's language writes it. */
export const inLocale = (d: Date, how: Intl.DateTimeFormatOptions) => d.toLocaleDateString(locale(), how);

/** A date (`YYYY-MM-DD`, or a moment) in a few letters, without a time zone shift: "3 Dec 2026". */
export function day(d: string): string {
  const [y, m, dd] = d.split("-").map(Number);
  return inLocale(d.length === 10 ? new Date(y, m - 1, dd) : new Date(d), { day: "numeric", month: "short", year: "numeric" });
}

/** Several things named in a row: "a, b and c". */
export const listed = (xs: string[]) => (xs.length < 2 ? xs.join("") : i18next.t("and", { list: xs.slice(0, -1).join(", "), last: xs.at(-1) }));

/** A date and its time, whole: what a relative one says on hover. */
export const moment = (ts: string) => new Date(ts).toLocaleString(locale());

/** A size: "1.5 MB", "1,5 Mo". */
export function size(n: number): string {
  const [v, unit] = bytes(n).split(" ") as [string, "B" | "KB" | "MB" | "GB" | "TB"];
  const digits = v.split(".")[1]?.length ?? 0;
  return i18next.t(`size.${unit}`, { n: Number(v).toLocaleString(i18next.language, { minimumFractionDigits: digits, useGrouping: false }) });
}
