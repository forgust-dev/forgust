import { useEffect, useRef, useState, type FocusEvent, type KeyboardEvent } from "react";
import { useTranslation } from "react-i18next";
import { CalendarDays, ChevronLeft, ChevronRight } from "lucide-react";
import { Popover } from "./controls";
import { composing } from "../shell/platform";
import { inLocale } from "../words";

/**
 * A date as the API writes it, "YYYY-MM-DD", read and written from its parts: a Date parsed
 * from that string is midnight UTC, a day off in some time zones.
 */
type Ymd = { y: number; m: number; d: number };

const pad = (n: number) => String(n).padStart(2, "0");
const iso = ({ y, m, d }: Ymd) => `${y}-${pad(m)}-${pad(d)}`;
const daysIn = (y: number, m: number) => new Date(y, m, 0).getDate();
const same = (a: Ymd | null, b: Ymd) => !!a && a.y === b.y && a.m === b.m && a.d === b.d;
const local = ({ y, m, d }: Ymd) => new Date(y, m - 1, d);
const ymd = (t: Date): Ymd => ({ y: t.getFullYear(), m: t.getMonth() + 1, d: t.getDate() });
const shift = (x: Ymd, days: number) => ymd(new Date(x.y, x.m - 1, x.d + days));
/** The same day a month away, or that month's last when it is shorter. */
function addMonths(x: Ymd, n: number): Ymd {
  const first = new Date(x.y, x.m - 1 + n, 1);
  const y = first.getFullYear();
  const m = first.getMonth() + 1;
  return { y, m, d: Math.min(x.d, daysIn(y, m)) };
}
/** Weeks start on Monday, as ISO dates do: 0 is Monday, 6 Sunday. */
const weekday = (x: Ymd) => (local(x).getDay() + 6) % 7;
/** Their names as the language chosen shortens them ("Mo", "lu"): the 1st of January 2024 was a Monday. */
const weekdays = () => Array.from({ length: 7 }, (_, i) => inLocale(new Date(2024, 0, i + 1), { weekday: "short" }).slice(0, 2));

function parse(s: string): Ymd | null {
  const r = /^(\d{4})-(\d{2})-(\d{2})$/.exec(s.trim());
  if (!r) return null;
  const x = { y: Number(r[1]), m: Number(r[2]), d: Number(r[3]) };
  return x.m >= 1 && x.m <= 12 && x.d >= 1 && x.d <= daysIn(x.y, x.m) ? x : null;
}

/** A month to pick a day in, none before `min`. Arrows move a day or a week, Page Up and Down a month. */
function Calendar({ value, onPick, min = "" }: { value: Ymd | null; onPick: (d: Ymd) => void; min?: string }) {
  const { t } = useTranslation();
  const [focus, setFocus] = useState<Ymd>(value ?? ymd(new Date()));
  // the keyboard moves focus with the day; the month buttons leave it where it is
  const keyed = useRef(true);
  const grid = useRef<HTMLDivElement>(null);
  const today = ymd(new Date());
  const first = { y: focus.y, m: focus.m, d: 1 };
  const start = shift(first, -weekday(first));
  const weeks = Array.from({ length: 6 }, (_, w) => Array.from({ length: 7 }, (_, i) => shift(start, w * 7 + i)));
  const title = inLocale(local(first), { month: "long", year: "numeric" });

  useEffect(() => {
    if (keyed.current) grid.current?.querySelector<HTMLButtonElement>('button[tabindex="0"]')?.focus();
  }, [focus]);

  const keys = (e: KeyboardEvent) => {
    const step = ({ ArrowLeft: -1, ArrowRight: 1, ArrowUp: -7, ArrowDown: 7 } as Record<string, number>)[e.key];
    const next =
      step != null
        ? shift(focus, step)
        : e.key === "PageUp"
          ? addMonths(focus, -1)
          : e.key === "PageDown"
            ? addMonths(focus, 1)
            : e.key === "Home"
              ? shift(focus, -weekday(focus))
              : e.key === "End"
                ? shift(focus, 6 - weekday(focus))
                : null;
    if (!next) return;
    e.preventDefault();
    keyed.current = true;
    setFocus(next);
  };
  const month = (n: number) => {
    keyed.current = false;
    setFocus(addMonths(focus, n));
  };

  return (
    <div className="calendar">
      <div className="calendar-head">
        <button type="button" className="icon-btn" aria-label={t("date.previous_month")} onClick={() => month(-1)}>
          <ChevronLeft size={16} />
        </button>
        <span className="calendar-title" aria-live="polite">
          {title}
        </span>
        <button type="button" className="icon-btn" aria-label={t("date.next_month")} onClick={() => month(1)}>
          <ChevronRight size={16} />
        </button>
      </div>
      <div className="calendar-grid" role="grid" aria-label={title} ref={grid} onKeyDown={keys}>
        <div className="calendar-row" role="row">
          {weekdays().map((w) => (
            <span key={w} className="calendar-wd" role="columnheader">
              {w}
            </span>
          ))}
        </div>
        {weeks.map((week, w) => (
          <div key={w} className="calendar-row" role="row">
            {week.map((d) => (
              <span key={iso(d)} role="gridcell" aria-selected={same(value, d)}>
                <button
                  type="button"
                  tabIndex={same(focus, d) ? 0 : -1}
                  className={`calendar-day${d.m !== focus.m ? " out" : ""}${same(today, d) ? " today" : ""}${same(value, d) ? " on" : ""}`}
                  aria-current={same(today, d) ? "date" : undefined}
                  aria-label={inLocale(local(d), { weekday: "long", day: "numeric", month: "long", year: "numeric" })}
                  // not `disabled`: the arrows still go through it
                  aria-disabled={iso(d) < min || undefined}
                  onClick={() => iso(d) >= min && onPick(d)}
                >
                  {d.d}
                </button>
              </span>
            ))}
          </div>
        ))}
      </div>
    </div>
  );
}

/**
 * A date: typed (YYYY-MM-DD) or picked on a calendar. `value` and `onChange` speak the API's
 * "YYYY-MM-DD", "" for none. A typed date counts once it is whole; an emptied field clears the
 * date when you leave it or press Enter, so retyping a date does not clear it on the way.
 * `min`: the first day it takes. What is not a date (or comes before it, or is missing though
 * `required`) stays as typed, and the browser refuses to send the form with it; a field that is in
 * no form, which saves by itself, shows its date again.
 */
export function DateField({ value, onChange, label, required, disabled, min = "" }: { value: string; onChange: (v: string) => void; label?: string; required?: boolean; disabled?: boolean; min?: string }) {
  const { t } = useTranslation();
  const [text, setText] = useState(value);
  const [open, setOpen] = useState(false);
  // a date set from elsewhere (picked, saved) shows as it is
  useEffect(() => setText(value), [value]);
  const day = (s: string) => {
    const d = parse(s);
    return d && iso(d) >= min ? d : null;
  };
  const input = useRef<HTMLInputElement>(null);
  const first = parse(min);
  const wrong =
    text === "" || day(text) ? "" : parse(text) && first ? t("date.too_early", { day: inLocale(local(first), { day: "numeric", month: "long", year: "numeric" }) }) : t("date.not_one");
  useEffect(() => input.current?.setCustomValidity(wrong), [wrong]);
  const type = (t: string) => {
    // spaces alone are an empty field, for the browser too
    setText(t.trim() && t);
    const d = day(t);
    if (d && iso(d) !== value) onChange(iso(d));
  };
  const leave = (e: FocusEvent<HTMLInputElement>) => {
    if (text === "" && !required) {
      if (value) onChange("");
    } else if (!day(text) && !e.currentTarget.form) setText(value);
  };
  // Enter sends the form with what the field shows: an emptied date first cleared, the form
  // sent once that is rendered, by its button (a disabled one sends nothing, as Enter would)
  const enter = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.key !== "Enter" || composing(e) || text !== "" || !value || required) return;
    e.preventDefault();
    onChange("");
    const submit = e.currentTarget.form?.querySelector<HTMLElement>('button:not([type]), button[type="submit"], input[type="submit"]');
    window.setTimeout(() => submit?.click());
  };
  const pick = (v: string) => {
    // the day it had already takes the place of what was typed over it
    setText(v);
    onChange(v);
    setOpen(false);
  };
  return (
    <span className="date-field">
      <input
        ref={input}
        type="text"
        autoComplete="off"
        placeholder={t("date.format")}
        aria-label={label}
        required={required}
        disabled={disabled}
        aria-invalid={wrong ? true : undefined}
        value={text}
        onChange={(e) => type(e.target.value)}
        onBlur={leave}
        onKeyDown={enter}
      />
      <Popover
        open={open}
        onOpenChange={setOpen}
        label={t("date.calendar")}
        trigger={
          <button type="button" className="icon-btn" aria-label={t("date.calendar")} title={t("date.pick")} disabled={disabled}>
            <CalendarDays size={15} />
          </button>
        }
      >
        <Calendar value={parse(value)} onPick={(d) => pick(iso(d))} min={min} />
        {value && !required && (
          <div className="calendar-foot">
            <button type="button" className="link-btn small" onClick={() => pick("")}>
              {t("date.clear")}
            </button>
          </div>
        )}
      </Popover>
    </span>
  );
}

/** A time of day typed "H:MM" or "HH:MM", as "HH:MM"; null while it is not one. */
function parseTime(s: string): string | null {
  const r = /^(\d{1,2}):(\d{2})$/.exec(s.trim());
  if (!r) return null;
  const h = Number(r[1]);
  const m = Number(r[2]);
  return h < 24 && m < 60 ? `${pad(h)}:${pad(m)}` : null;
}

/** The time a day given without one takes, unless the field says otherwise: its end. */
const END_OF_DAY = "23:59";

/** What a time field accepts, for the browser to refuse the form while it holds something else. */
const TIME_PATTERN = "\\s*([01]?\\d|2[0-3]):[0-5]\\d\\s*";

/**
 * A date and a time of day: the date as a `DateField` (typed or picked on the calendar), the
 * time typed (HH:MM). `value` and `onChange` speak "YYYY-MM-DDTHH:MM" in local time, as
 * `<input type="datetime-local">` does, "" for none. A date given without a time takes
 * `defaultTime` (shown, to change): the end of its day, as an end wants, or "00:00" where the
 * date is when something starts. Clearing the date clears both. In a `FieldGroup`, which names
 * the two. The time stays as typed until you leave it; one that is not a time yet, or a time
 * without its date, keeps the form from being sent.
 */
export function DateTimeField({ value, onChange, defaultTime = END_OF_DAY }: { value: string; onChange: (v: string) => void; defaultTime?: string }) {
  const { t } = useTranslation();
  const [date = "", time = ""] = value ? value.split("T") : [];
  const [text, setText] = useState(time);
  // the time this field last sent: its echo leaves the text as typed
  const sent = useRef(time);
  // a time set from elsewhere (a date picked, saved, removed) shows as it is
  useEffect(() => {
    if (time !== sent.current) setText(time);
    sent.current = time;
  }, [time]);
  const send = (d: string, hm: string) => {
    sent.current = hm;
    onChange(`${d}T${hm}`);
  };
  // a time typed before the date counts once the date comes; one half typed stays to finish
  const setDate = (d: string) => {
    if (!d) return onChange("");
    const hm = parseTime(text);
    if (hm || text.trim() === "") return onChange(`${d}T${hm ?? (time || defaultTime)}`);
    send(d, time || defaultTime);
  };
  const type = (t: string) => {
    setText(t);
    const hm = parseTime(t);
    if (hm && date && hm !== time) send(date, hm);
  };
  // left, a time shows as HH:MM, and an emptied one as the day's default
  const leave = () => {
    const hm = parseTime(text);
    if (hm) setText(hm);
    else if (text.trim() === "" && date) {
      setText(defaultTime);
      if (time !== defaultTime) send(date, defaultTime);
    }
  };
  // Enter sends the form, but not while the time is half typed
  const enter = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.key !== "Enter" || composing(e)) return;
    if (text.trim() !== "" && !parseTime(text)) e.preventDefault();
  };
  return (
    <span className="datetime-field">
      <DateField value={date} onChange={setDate} label={t("date.date")} required={!date && !!parseTime(text)} />
      <input
        type="text"
        className="time-field"
        autoComplete="off"
        placeholder="HH:MM" // not words: a format
        aria-label={t("date.time")}
        pattern={TIME_PATTERN}
        title={t("date.time_hint")}
        aria-invalid={text.trim() !== "" && !parseTime(text) ? true : undefined}
        value={text}
        onChange={(e) => type(e.target.value)}
        onBlur={leave}
        onKeyDown={enter}
      />
    </span>
  );
}
