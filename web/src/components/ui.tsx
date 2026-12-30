import { Component, createContext, Fragment, useContext, useEffect, useLayoutEffect, useRef, useState, type FocusEvent, type FormEvent, type InputHTMLAttributes, type ReactNode, type RefObject } from "react";
import { Check, ChevronDown, Copy, Eye, EyeOff, Loader2, Lock, Search, X, type LucideIcon } from "lucide-react";
import { Link, matchPath, useLocation } from "react-router-dom";
import { ApiError, isRefusal, LEVELS } from "../api/client";
import { size } from "../words";
import { settingsTitled } from "../pages/project/settingsPages";
import { AS_TYPED, Select } from "./controls";
import { useConfirm, type Ask } from "../shell/dialog";
import { usePageTitle } from "../shell/title";
import { useAvatarVersions } from "../prefetch";
import i18next from "i18next";
import { Trans, useTranslation } from "react-i18next";
import { SPINNER_DELAY, unlessLeft } from "../shell/arrive";
import { useGoing } from "../shell/heading";
import { useNav } from "../shell/nav";

/** A loader that comes within this of the last one's leaving goes on with its wait. */
const SAME_WAIT = 100;
// One wait can pass through several loaders (the session, a page's code, then its data):
// they share when it began, so the next one goes on where the last one was.
let waitBegan = 0;
let loaders = 0;
let lastGone = -Infinity;
/** The wait on screen is a page's: the session, a page's code, then its data. */
let pageWait = false;

/** A path in code (a file, an API's operation), or a dotted name (`Order.Line`, with `at="."`):
 * a narrow column breaks it after a slash (or what `at` holds) rather than inside a name, unless a
 * name is too long for the line. */
export function PathCode({ text, at = "/" }: { text: string; at?: string }) {
  // each part ends with its separator, the line free to break after it
  const parts: string[] = [];
  let from = 0;
  for (let i = 0; i < text.length; i++) {
    if (at.includes(text[i])) {
      parts.push(text.slice(from, i + 1));
      from = i + 1;
    }
  }
  parts.push(text.slice(from));
  return (
    <code className="path-code">
      {parts.map((part, i) => (
        <Fragment key={i}>
          {i > 0 && <wbr />}
          {part}
        </Fragment>
      ))}
    </code>
  );
}

/** A loader that shows only once a wait has lasted SPINNER_DELAY (styles.css fades it in). A
 *  page's (`page`: the session, a page's code, under the app's top bar) is a line under that bar,
 *  and so is a loader that goes on with its wait (the page's data): the page builds up beneath it
 *  without moving it, where a spinner would go down with each layer. A loader that starts a wait of
 *  its own, in a page already there, is a spinner where its content will be. */
export function Spinner({ label: says, page = false }: { label?: string; page?: boolean }) {
  const { t } = useTranslation();
  const label = says ?? t("loading");
  const ref = useRef<HTMLDivElement>(null);
  // read once, as it first renders: whether a page's wait is going on
  const [line] = useState(() => page || (pageWait && (loaders > 0 || performance.now() - lastGone <= SAME_WAIT)));
  // timed when it reaches the screen, not when it renders: React can hold a render back
  // (a page's code arrived just after its fallback showed), and a loader hidden by a
  // Suspense fallback comes back through here too
  useLayoutEffect(() => {
    const now = performance.now();
    // a new wait unless another loader is on screen or just left it
    if (loaders === 0 && now - lastGone > SAME_WAIT) {
      waitBegan = now;
      pageWait = line;
    } else if (line) pageWait = true;
    loaders++;
    const waited = now - waitBegan;
    const el = ref.current;
    if (el) {
      el.style.animationDelay = `${SPINNER_DELAY - waited}ms`;
      // the arc goes on turning, the line on running, from where the last loader's was
      const moving = el.firstElementChild as HTMLElement | SVGElement | null;
      if (moving) moving.style.animationDelay = `${-waited}ms`;
    }
    return () => {
      loaders--;
      lastGone = performance.now();
    };
  }, [line]);
  if (line) {
    return (
      <div className="page-loading" ref={ref} role="progressbar" aria-label={label}>
        <span />
      </div>
    );
  }
  return (
    <div className="spinner" ref={ref}>
      <Loader2 size={16} className="spin" aria-hidden="true" />
      {label}
    </div>
  );
}

export function ErrorBox({ error }: { error: unknown }) {
  if (!error) return null;
  const msg = error instanceof ApiError ? error.message : String(error);
  return <div className="alert error">{msg}</div>;
}

/**
 * What a box in a page sends (a comment, a reply, a new title): once at a time, and `done` (empty it,
 * close it) only once `f` has ended. `f` waits for the page to be read again too: what was sent takes
 * the box's place, where closing it first showed the page without either for a moment.
 */
export function useSend() {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<unknown>(null);
  const send = async (f: () => Promise<unknown>, done: () => void) => {
    if (busy) return;
    setBusy(true);
    try {
      await f();
      setError(null);
      done();
    } catch (err) {
      setError(err);
    }
    setBusy(false);
  };
  return { busy, error, setError, send };
}

type Asked = { isLoading: boolean; failureCount: number; errorUpdateCount: number };
/** A query a page waits for before it shows (so that it comes in one piece): only its first
 *  try. A server error is tried again, seconds later: the page shows without it meanwhile, and
 *  stays when it is asked again after that (an event), which would take it away each time. */
export const awaiting = (q: Asked) => q.isLoading && q.failureCount === 0 && q.errorUpdateCount === 0;

/** The same, for what a page can do without: for a second at most. */
export function useWaiting(q: Asked) {
  const waits = awaiting(q);
  return !useLate(waits) && waits;
}

/** Whether `on` has lasted a second. */
export function useLate(on: boolean) {
  const [late, setLate] = useState(false);
  useEffect(() => {
    setLate(false);
    if (!on) return;
    const t = setTimeout(() => setLate(true), 1000);
    return () => clearTimeout(t);
  }, [on]);
  return on && late;
}

/** What to say in place of what was asked for, if anything: refused, or never had. Read again and not
 *  answered (the network, a restart), what is on screen stays: a page being read, a comment being written. */
export const readError = (q: { error: unknown; data: unknown }) => (q.data === undefined || isRefusal(q.error) ? q.error : null);

/** A check, about now (is the server well?): one that failed takes the place of the last that did not. */
export const checked = <T,>(q: { isLoading: boolean; isError: boolean; error: unknown; data: T | undefined }) => ({ isLoading: q.isLoading, error: q.error, data: q.isError ? undefined : q.data });

/** What asking for more of a list says when it fails, by its button: the rest of the list stays. */
export const MoreFailed = ({ q }: { q: { isFetchNextPageError: boolean; error: unknown } }) => (q.isFetchNextPageError ? <ErrorBox error={q.error} /> : null);

/** Loading / error / content in one place for queries. `hold`: something that comes in with it is
 *  still on its way. What stays on screen until the next answer comes (`keepPreviousData`) has the
 *  page's line over it once that lasts. */
export function Q<T>({ q, hold, children }: { q: { isLoading: boolean; error: unknown; data: T | undefined; isPlaceholderData?: boolean }; hold?: boolean; children: (d: T) => ReactNode }) {
  if (q.isLoading || hold) return <Spinner />;
  const error = readError(q);
  if (error) {
    if (error instanceof ApiError && error.status === 404) return <NotFound />;
    return <ErrorBox error={error} />;
  }
  if (q.data === undefined) return null;
  return (
    <>
      {q.isPlaceholderData && <Spinner page />}
      {children(q.data)}
    </>
  );
}

export function NotFound() {
  const { t } = useTranslation();
  usePageTitle(t("not_found.title"));
  return (
    <Lost title={t("not_found.title")} ways={<WaysBack />}>
      <p>{t("not_found.text")}</p>
    </Lost>
  );
}

/** What a page with nothing to show at its address says (not found, not for one's role, broken):
 *  a page's title, why, then the ways on. */
export function Lost({ title, ways, children }: { title: string; ways: ReactNode; children: ReactNode }) {
  return (
    <div className="empty lost">
      <h2>{title}</h2>
      {children}
      <div className="lost-ways">{ways}</div>
    </div>
  );
}

/** The ways on from there: back to the project or the group the page is in, then Home. */
export function WaysBack() {
  const { t } = useTranslation(["common", "nav"]);
  const nav = useNav();
  const { pathname } = useLocation();
  const at = nav.kind === "project" ? nav.project : nav.kind === "group" ? nav.group : null;
  // its own page is the one that failed: Home alone
  if (!at || pathname === `/${at.full_path}`) return <Link to="/">{t("back_to_home")}</Link>;
  return (
    <>
      <Link to={`/${at.full_path}`}>{t("nav:back_to", { name: at.name })}</Link>
      <Link to="/">{t("nav:menu.home")}</Link>
    </>
  );
}

export function Empty({ children }: { children: ReactNode }) {
  return <div className="empty">{children}</div>;
}

/**
 * A page that fails to render shows what happened, in the app around it,
 * instead of leaving the whole window blank; it tries again once `resetKey`
 * (the address) changes. Not a React key: the pages keep their state.
 */
export class PageErrorBoundary extends Component<{ resetKey: string; children: ReactNode }, { error: unknown }> {
  state: { error: unknown } = { error: null };

  static getDerivedStateFromError(error: unknown) {
    return { error };
  }

  componentDidCatch(error: unknown) {
    console.error(error);
  }

  componentDidUpdate(prev: { resetKey: string }) {
    if (this.state.error != null && prev.resetKey !== this.props.resetKey) this.setState({ error: null });
  }

  render() {
    if (this.state.error == null) return this.props.children;
    return (
      <Lost title={i18next.t("page_failed")} ways={<WaysBack />}>
        <p>{this.state.error instanceof Error ? this.state.error.message : String(this.state.error)}</p>
      </Lost>
    );
  }
}

/** What a state means, one color each on every page (styles.css, "states"): fine, broke, waits,
 *  runs, merged, or nothing to say. */
export type Tone = "ok" | "danger" | "warn" | "info" | "merged" | "neutral";

/** A thing's state, as the UI convention draws it: a pill tinted with its tone, its icon and its
 *  word; a spinner (Loader2) turns. `className` adds what styles and tests key on (`mr-state opened`). */
export function StateBadge({ tone, icon: Icon, children, className, title }: { tone: Tone; icon?: LucideIcon; children: ReactNode; className?: string; title?: string }) {
  return (
    <span className={`state tone-${tone}${className ? ` ${className}` : ""}`} title={title}>
      {Icon && <Icon size={13} aria-hidden className={Icon === Loader2 ? "spin" : undefined} />}
      {children}
    </span>
  );
}

/** Shows, in their place, those over the few of a list that show at first ("6 more"). */
export const ShowMore = ({ says, onClick }: { says: string; onClick: () => void }) => (
  <button type="button" className="btn small flow-fold" aria-expanded={false} onClick={onClick}>
    {says} <ChevronDown size={13} aria-hidden />
  </button>
);

/** A button whose click looks something up, or asks, before it acts: busy meanwhile, so that it acts once. */
export function BusyButton({ run, disabled, children, ...rest }: { run: () => Promise<unknown>; className: string; disabled?: boolean; title?: string; children: ReactNode }) {
  const [busy, setBusy] = useState(false);
  const click = () => {
    setBusy(true);
    void run().finally(() => setBusy(false));
  };
  return (
    <button type="button" {...rest} disabled={disabled || busy} aria-busy={busy || undefined} onClick={click}>
      {children}
    </button>
  );
}

/** A property of a thing (a role, its visibility, a kind), as the UI convention draws it: a fine
 *  grey outline, never colored, so that it never reads as a state. */
export function Badge({ children }: { children: ReactNode }) {
  return <span className="badge">{children}</span>;
}

// AS_TYPED lives with the form controls, which use it too; fields take it from here
export { AS_TYPED };

/**
 * A password input with a button that shows what was typed, and hides it again. The button is
 * named "Show" (pressed while shown): a name with "password" in it would answer for the field.
 */
export function PasswordInput(props: Omit<InputHTMLAttributes<HTMLInputElement>, "type">) {
  const { t } = useTranslation();
  const [shown, setShown] = useState(false);
  return (
    <span className="password-input">
      <input {...props} type={shown ? "text" : "password"} />
      <button type="button" className="icon-btn" aria-label={t("password.show_label")} aria-pressed={shown} title={shown ? t("password.hide") : t("password.show")} onClick={() => setShown(!shown)}>
        {shown ? <EyeOff size={15} /> : <Eye size={15} />}
      </button>
    </span>
  );
}

export function Field({ label, hint, children }: { label: string; hint?: ReactNode; children: ReactNode }) {
  return (
    <label className="field">
      {label}
      {children}
      {hint && <span className="hint">{hint}</span>}
    </label>
  );
}

/** Like Field, for groups of controls (a label element would name them all). */
export function FieldGroup({ label, hint, children }: { label: string; hint?: string; children: ReactNode }) {
  return (
    <div className="field" role="group" aria-label={label}>
      <span>{label}</span>
      {children}
      {hint && <span className="hint">{hint}</span>}
    </div>
  );
}

export function Card({ title, actions, children }: { title?: ReactNode; actions?: ReactNode; children: ReactNode }) {
  return (
    <div className="card">
      {title && (
        <div className="card-head">
          <strong className="grow">{title}</strong>
          {actions}
        </div>
      )}
      <div className="card-body">{children}</div>
    </div>
  );
}

/** One of a page's tabs, that has an address: `on`, the one shown where the address does not say it
 *  alone; without one, it leads nowhere yet. */
export type PageTab = { to?: string; label: ReactNode; end?: boolean; on?: boolean };

/** The tab an address is: the one that names all of it (`?view=timeline`), else its page's. */
const tabAt = (tabs: PageTab[], at: { pathname: string; search: string }) =>
  tabs.find((t) => t.to === at.pathname + at.search) ?? tabs.find((t) => !!t.to && !!matchPath({ path: t.to.split("?")[0], end: !!t.end }, at.pathname));

/** A page's tabs, an address each: the one chosen is lit from the click on, while what it shows
 *  comes. `children` end their line. */
export function Tabs({ items, className, label, children }: { items: PageTab[]; className?: string; label?: string; children?: ReactNode }) {
  const at = useLocation();
  const going = useGoing();
  const next = going && tabAt(items, going);
  const here = items.find((t) => t.on) ?? tabAt(items, at);
  return (
    <nav className={className ? `tabs ${className}` : "tabs"} aria-label={label}>
      {items.map((t, i) => {
        const on = t === (next ?? here);
        return t.to ? (
          <Link key={i} to={t.to} className={on ? "active" : ""} aria-current={on ? "page" : undefined}>
            {t.label}
          </Link>
        ) : (
          <span key={i} className="tab-disabled">
            {t.label}
          </span>
        );
      })}
      {children}
    </nav>
  );
}

/**
 * Puts `text` on the clipboard; false when the browser would not. Over plain HTTP (but
 * localhost) there is no `navigator.clipboard`, and it may refuse: then the old way, a
 * selected hidden field and `execCommand("copy")`.
 */
export async function copyText(text: string): Promise<boolean> {
  if (navigator.clipboard) {
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {
      // refused: the old way may still work
    }
  }
  return execCopy(text);
}

function execCopy(text: string): boolean {
  const back = document.activeElement instanceof HTMLElement && document.activeElement !== document.body ? document.activeElement : null;
  const sel = document.getSelection();
  const ranges = sel ? Array.from({ length: sel.rangeCount }, (_, i) => sel.getRangeAt(i)) : [];
  const area = document.createElement("textarea");
  area.value = text;
  // no keyboard on a phone
  area.readOnly = true;
  area.setAttribute("aria-hidden", "true");
  area.tabIndex = -1;
  area.className = "copy-buffer";
  // beside what has the focus, else in the window on top (Safari and Firefox on a Mac do not
  // focus a clicked button): a window's focus trap keeps it from the rest of the page
  const windows = document.querySelectorAll('[role="dialog"], [role="alertdialog"]');
  (back?.parentElement ?? windows[windows.length - 1] ?? document.body).append(area);
  area.focus({ preventScroll: true });
  // (what iOS needs: select() is not enough there)
  area.setSelectionRange(0, text.length);
  let ok = false;
  try {
    ok = document.execCommand("copy");
  } catch {
    // refused
  }
  area.remove();
  back?.focus({ preventScroll: true });
  if (sel) {
    sel.removeAllRanges();
    for (const r of ranges) sel.addRange(r);
  }
  return ok;
}

/** Selects what `el` shows (a field's value, else its text), for a copy by hand once copying failed. */
export function selectText(el: HTMLElement | null) {
  if (!el) return;
  if (el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement) {
    el.focus();
    el.select();
    return;
  }
  const sel = document.getSelection();
  sel?.selectAllChildren(el);
}

/** What a copy button shows: nothing yet, a copy that went through, or one the browser refused. */
export type Copied = "copied" | "failed" | null;

/** How long a refused copy says so: longer than a done one, it is read, and the text copied by hand. */
export const COPY_FAILED_MS = 4000;

/**
 * `[copied, copy, shown]`: copy text (or what a function yields, already at hand: a browser lets
 * a page copy only just after the click) and say for a moment whether it went through; `copy`
 * resolves to that too. Refused, what `shown` is on (the field or block showing the text) is
 * selected, to copy by hand.
 */
export function useCopy<E extends HTMLElement = HTMLElement>(ms = 1200): [Copied, (text: string | (() => Promise<string>)) => Promise<boolean>, RefObject<E | null>] {
  const [copied, setCopied] = useState<Copied>(null);
  const shown = useRef<E>(null);
  const timer = useRef<ReturnType<typeof setTimeout>>(undefined);
  useEffect(() => () => clearTimeout(timer.current), []);
  const copy = async (text: string | (() => Promise<string>)) => {
    const ok = await (typeof text === "string" ? copyText(text) : text().then(copyText, () => false));
    if (!ok) selectText(shown.current);
    setCopied(ok ? "copied" : "failed");
    clearTimeout(timer.current);
    timer.current = setTimeout(() => setCopied(null), ok ? ms : COPY_FAILED_MS);
    return ok;
  };
  return [copied, copy, shown];
}

/** `v`, once it has stopped changing for `ms`. */
export function useDebounced<T>(v: T, ms: number) {
  const [d, setD] = useState(v);
  useEffect(() => {
    const t = setTimeout(() => setD(v), ms);
    return () => clearTimeout(t);
  }, [v, ms]);
  return d;
}

/**
 * What the list on screen was asked for. Searched or filtered, a list stays until the next one comes
 * (`keepPreviousData`); what the page says of it ("No issue matches “…”") goes with it, not ahead of it.
 */
export function useListed<T>(q: { isPlaceholderData: boolean }, asked: T): T {
  const [listed, setListed] = useState(asked);
  const now = q.isPlaceholderData ? listed : asked;
  if (JSON.stringify(now) !== JSON.stringify(listed)) setListed(now);
  return now;
}

export function CopyField({ value }: { value: string }) {
  const { t } = useTranslation();
  const [copied, copy, shown] = useCopy<HTMLInputElement & HTMLTextAreaElement>();
  const field = { ref: shown, readOnly: true, value, onFocus: (e: FocusEvent<HTMLInputElement | HTMLTextAreaElement>) => e.currentTarget.select(), "aria-label": t("copy.value") };
  return (
    <div className="clone">
      {/* a private key takes several lines: the first shows, saying what it is, and all are copied */}
      {value.includes("\n") ? <textarea className="one-line" rows={1} wrap="off" {...field} /> : <input {...field} />}
      <button className="btn" type="button" onClick={() => copy(value)}>
        <CopyLabel copied={copied} />
      </button>
    </div>
  );
}

/** Commands to run elsewhere, or a file to write: in a box of their own, with Copy in its corner. */
export function Commands({ text }: { text: string }) {
  const [copied, copy, shown] = useCopy<HTMLPreElement>();
  return (
    <div className="commands">
      <pre ref={shown}>
        <code>{text}</code>
      </pre>
      <button className="btn small" type="button" onClick={() => copy(text)}>
        <CopyLabel copied={copied} />
      </button>
    </div>
  );
}

/** Copies a command from a row, for what the row is about (`of`): its tip is the command itself. */
export function CopyCommand({ text, of }: { text: string; of: string }) {
  const { t } = useTranslation();
  const [copied, copy] = useCopy();
  return (
    <button type="button" className="btn small" title={text} aria-label={t("copy.command", { name: of })} onClick={() => copy(text)}>
      <CopyLabel copied={copied} />
    </button>
  );
}

/** "Copy", or for a moment a green check and "Copied" (a red cross and "Failed" when the browser
 *  refused), in one cell: the button keeps its width, nothing beside it moves, and one fades into
 *  the other (`.copy-swap`, as `CopyIcon`). */
export function CopyLabel({ copied }: { copied: Copied }) {
  const { t } = useTranslation();
  return (
    <span className="copy-swap copy-label" data-copied={copied ?? undefined}>
      <span className="copy-idle">{t("copy.copy")}</span>
      <span className="copy-done">
        <Check size={13} aria-hidden /> {t("copy.copied")}
      </span>
      <span className="copy-fail">
        <X size={13} aria-hidden /> <Trans t={t} i18nKey="copy.failed" components={{ more: <span className="visually-hidden" /> }} />
      </span>
    </span>
  );
}

/** A copy button's icon (`icon`, the copy sign by default), which fades into a green check for a
 *  moment once copied (a red cross when the browser refused), and back: the same everywhere
 *  something is copied. */
export function CopyIcon({ copied, size, icon: Icon = Copy }: { copied: Copied; size: number; icon?: LucideIcon }) {
  return (
    <span className="copy-swap" data-copied={copied ?? undefined}>
      <Icon size={size} className="copy-idle" aria-hidden />
      <Check size={size} className="copy-done" aria-hidden />
      <X size={size} className="copy-fail" aria-hidden />
    </span>
  );
}

/** Who may see a project or a group. Its words are in the language chosen as they are read: what
 *  shows them calls `useTranslation`. */
export const VISIBILITY_OPTIONS: { value: string; label: string; hint: string }[] = (["private", "internal", "public"] as const).map((value) => ({
  value,
  get label() {
    return i18next.t(`visibility.${value}`);
  },
  get hint() {
    return i18next.t(`visibility_hint.${value}`);
  },
}));

export function VisibilitySelect({ value, onChange, label, disabled }: { value: string; onChange: (v: string) => void; label?: string; disabled?: boolean }) {
  useTranslation();
  return <Select value={value} onChange={onChange} options={VISIBILITY_OPTIONS} label={label} disabled={disabled} />;
}

/**
 * A settings form's submit: clears the messages, runs `f`, then says `done`
 * and calls `onDone` (its cache refresh), or shows the error. With `ask`, it
 * asks first, in the app's dialog: cancelling changes nothing and says nothing.
 */
export function useFormRun(onDone: () => void = () => {}) {
  const [msg, setMsg] = useState<string | null>(null);
  const [error, setError] = useState<unknown>(null);
  const confirm = useConfirm();
  const run = (f: () => Promise<unknown>, done: string, ask?: Omit<Ask, "input">) => async (e?: FormEvent) => {
    e?.preventDefault();
    if (ask && !(await confirm(ask))) return;
    setError(null);
    setMsg(null);
    try {
      await f();
      setMsg(done);
      onDone();
    } catch (err) {
      setError(err);
    }
  };
  return { run, msg, error };
}

export const levelName = (l: string) => i18next.t(`role.${l as "owner"}`, { defaultValue: l });
/** The same as a mark (a badge, after a name): "owner". */
export const levelMark = (l: string) => i18next.t(`role_mark.${l as "owner"}`, { defaultValue: l });

export function LevelSelect({ value, onChange, levels, label }: { value: string; onChange: (v: string) => void; levels?: readonly string[]; label?: string }) {
  const all = levels ?? LEVELS;
  return <Select value={value} onChange={onChange} options={all.map((l) => ({ value: l, label: levelName(l) }))} label={label} />;
}

/** One-time secret display (tokens are shown once). */
export function NewSecret({ token, username, note }: { token: string; username?: string | null; note?: string }) {
  const { t } = useTranslation();
  return (
    <div className="token-box stack" style={{ gap: 6 }}>
      <strong>{note ?? t("new_secret.copy_now")}</strong>
      {username && (
        <span>
          <Trans t={t} i18nKey="new_secret.username" values={{ username }} components={{ code: <code /> }} />
        </span>
      )}
      <CopyField value={token} />
    </div>
  );
}

/** What the menu beside the page says of it: its section, and its entry in the section's
 *  pages (shell/Shell.tsx, useFrameNames); nothing while the menu shows no words. */
export const FrameNames = createContext<readonly string[]>([]);

/** The menu entry a list title names in other words, as the menu says it: "Pipeline schedules" is
 *  Schedules, "CI/CD settings" CI/CD. A title from people's own words (a milestone's) names none. */
const entryOf = (title: string) => (title.toLowerCase() === i18next.t("titles.pipeline_schedules").toLowerCase() ? i18next.t("nav:menu.schedules") : settingsTitled(title));

/** The top of a list page: a title, an optional line under it, actions on the right. A
 *  title that names what the frame already names ("Issues", "CI/CD settings") is left to
 *  assistive tech: the page starts with its line and its actions. */
/** Whether the menu beside the page names it (FrameNames): its title is then left to assistive
 *  tech, and a list's main action goes to the end of its filter row (as GitHub puts "New
 *  issue"), the height of the controls beside it. Not named (a phone, the menu folded), the
 *  title shows, and the action beside it. */
export function useNamed(title: ReactNode) {
  const names = useContext(FrameNames);
  useTranslation();
  if (typeof title !== "string") return false;
  const said = [title, entryOf(title)].map((s) => s?.toLowerCase());
  return names.some((n) => said.includes(n.toLowerCase()));
}

export function ListHead({ title, sub, children }: { title: ReactNode; sub?: ReactNode; children?: ReactNode }) {
  // the page's title names its tab too
  usePageTitle(typeof title === "string" ? title : null);
  const said = useNamed(title);
  const actions = children ? <div className="list-actions">{children}</div> : null;
  // named by the menu: the title is left to assistive tech
  if (said && !sub && !actions) return <h1 className="visually-hidden">{title}</h1>;
  return (
    <header className="list-head">
      <div className="grow">
        <h1 className={said ? "visually-hidden" : undefined}>{title}</h1>
        {sub && <div className="list-sub">{sub}</div>}
      </div>
      {actions}
    </header>
  );
}

/** A part of a sentence that shows only at times: `opened<in> in <a/></in>`, its component `in`. */
export function When({ on, children }: { on: boolean; children?: ReactNode }) {
  return on ? <>{children}</> : null;
}

/** The words the style sheet adds to Markdown the server rendered (`content: var(--word-closed)`),
 *  in the language chosen: once, for the whole page (PaletteHost). */
export function useStyleWords() {
  const { t } = useTranslation();
  useLayoutEffect(() => {
    for (const word of ["closed", "merged", "suggestion"] as const) document.documentElement.style.setProperty(`--word-${word}`, JSON.stringify(t(`markdown.${word}`)));
  }, [t]);
}

/** A number with its name, and a line about it under (a card in a `.stat-grid`). */
export function Stat({ label, value, hint, to }: { label: string; value: ReactNode; hint?: ReactNode; to?: string }) {
  return (
    <div className="stat">
      <span className="stat-label">{label}</span>
      <span className="stat-value">{to ? <Link to={to}>{value}</Link> : value}</span>
      {hint && (
        <span className="small muted" style={{ overflowWrap: "anywhere" }}>
          {hint}
        </span>
      )}
    </div>
  );
}

/** Underlined tabs that filter a list (state, status…), with optional counts. */
export function FilterTabs<T extends string>({ value, onChange, options, label }: { value: T; onChange: (v: T) => void; options: { value: T; label: ReactNode; count?: number }[]; label: string }) {
  return (
    <nav className="tabs filter-tabs" aria-label={label}>
      {options.map((o) => (
        <button key={o.value} type="button" className={o.value === value ? "active" : ""} aria-pressed={o.value === value} onClick={() => onChange(o.value)}>
          {o.label}
          {o.count != null && <span className="tab-count">{o.count}</span>}
        </button>
      ))}
    </nav>
  );
}

/** A filter input with a search icon. */
export function SearchField({ value, onChange, placeholder, autoFocus }: { value: string; onChange: (v: string) => void; placeholder: string; autoFocus?: boolean }) {
  return (
    <label className="search-field">
      <Search size={14} aria-hidden />
      <input type="search" value={value} placeholder={placeholder} aria-label={placeholder} autoFocus={autoFocus} {...AS_TYPED} onChange={(e) => onChange(e.target.value)} />
    </label>
  );
}

/** A short sha that copies the full one. */
export function ShaCopy({ sha, to }: { sha: string; to?: string }) {
  const { t } = useTranslation();
  const [copied, copy] = useCopy();
  return (
    <span className="sha-copy">
      {to ? (
        <Link to={to} className="sha">
          {sha.slice(0, 8)}
        </Link>
      ) : (
        <span className="sha">{sha.slice(0, 8)}</span>
      )}
      <button
        type="button"
        className="icon-btn"
        title={t("copy.sha")}
        aria-label={t("copy.sha")}
        onClick={() => copy(sha)}
      >
        <CopyIcon copied={copied} size={13} />
      </button>
    </span>
  );
}

/** The page's title, while it shows (a phone, the menu folded): the section it starts with, when
 *  it has the same name, leaves it to the page. */
export const PageName = createContext<string | null>(null);

/**
 * A block of a settings page: what it is about on the left (title and a
 * sentence), its controls on the right; stacked on small screens.
 */
export function Section({ title, description, actions, danger, id, children }: { title: ReactNode; description?: ReactNode; actions?: ReactNode; danger?: boolean; id?: string; children: ReactNode }) {
  const page = useContext(PageName);
  const said = page !== null && title === page;
  return (
    <section id={id} className={`settings-section ${danger ? "danger" : ""}`}>
      <div className="settings-intro">
        <h2 className={said ? "page-named" : undefined}>{title}</h2>
        {description && <p>{description}</p>}
        {actions && <div className="settings-actions">{actions}</div>}
      </div>
      <div className="settings-body">{children}</div>
    </section>
  );
}

/** A stable hue per name, so people keep their avatar colour. */
export function hue(name: string) {
  let h = 0;
  for (const c of name) h = (h * 31 + c.charCodeAt(0)) % 360;
  return h;
}

/** Avatar URLs that answered 404 in this page's life: not asked again. */
const missing = new Set<string>();
/** Those that loaded: shown with the page the next times, not after a blink of the initial. */
const loaded = new Set<string>();

/** An image laid over a fallback (initials) once it has loaded; never a broken icon. */
function Photo({ src }: { src?: string | null }) {
  const known = !!src && loaded.has(src);
  const [shown, setShown] = useState(known);
  const [gone, setGone] = useState(() => !src || missing.has(src));
  if (!src || gone) return null;
  return (
    <img
      src={src}
      alt=""
      loading={known ? "eager" : "lazy"}
      decoding={known ? "sync" : "async"}
      className={shown ? "shown" : undefined}
      onLoad={() => {
        loaded.add(src);
        setShown(true);
      }}
      onError={() => {
        missing.add(src);
        setGone(true);
      }}
    />
  );
}

/**
 * A person's picture, or their initial on their colour: the colour of their username, the
 * same wherever they show. With `username`, the picture is theirs when they set one: asked
 * for only then, once the list of who has one is known (signed out, asked anyway). `src`
 * overrides (null: none), e.g. a versioned URL.
 */
export function Avatar({ name, ok, title, username, src, className }: { name: string; ok?: boolean; title?: string; username?: string | null; src?: string | null; className?: string }) {
  const known = useAvatarVersions();
  const own = username ? `/api/v1/users/${encodeURIComponent(username)}/avatar` : null;
  const url = src !== undefined ? src : !own || known === undefined ? null : known === null ? own : known[username!] ? `${own}?v=${known[username!]}` : null;
  return (
    <span className={`avatar ${ok ? "ok" : ""} ${className ?? ""}`} title={title} style={{ "--h": hue(username || name) } as React.CSSProperties} aria-hidden={title ? undefined : true}>
      <span className="letter">{([...name][0] ?? "?").toUpperCase()}</span>
      <Photo key={url ?? ""} src={url} />
    </span>
  );
}

/** `text` with what was searched for marked (a search ignores case); from `from` to `to`, the part of it that shows. */
export function Marked({ text, term, from = 0, to = text.length }: { text: string; term?: string; from?: number; to?: number }) {
  if (!term) return <>{text.slice(from, to)}</>;
  const parts = text.split(new RegExp(`(${term.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")})`, "gi"));
  let at = 0;
  // the separator is captured: every other part is a match
  return (
    <>
      {parts.map((p, i) => {
        const shown = p.slice(Math.max(0, from - at), Math.max(0, to - at));
        at += p.length;
        return i % 2 && shown ? <mark key={i}>{shown}</mark> : shown;
      })}
    </>
  );
}

/** Where a project or a group is (inside a `.place`): the groups it is in, quieter, then its own name;
 *  with no room those end in "…", not it. Its parts are boxes a screen reader reads apart: what holds
 *  it is named whole. */
export function PlacePath({ path, term }: { path: string; term?: string }) {
  const own = path.lastIndexOf("/") + 1;
  return (
    <>
      {own > 0 && (
        <span className="ns">
          <Marked text={path} term={term} to={own} />
        </span>
      )}
      <span className="name">
        <Marked text={path} term={term} from={own} />
      </span>
    </>
  );
}

/** A project's or group's picture, or its initial on a tile. */
export function Tile({ name, src, group, big }: { name: string; src?: string | null; group?: boolean; big?: boolean }) {
  return (
    <span className={`tile${group ? " group" : ""}${big ? " big" : ""}`}>
      <span className="letter">{name[0]?.toUpperCase()}</span>
      <Photo key={src ?? ""} src={src} />
    </span>
  );
}

type Authored = { author_username?: string | null; author_name?: string | null; imported_author?: string | null; author_bot?: boolean };

/** A person's name linking to their profile at `/<username>`. */
export function UserLink({ username, children, className }: { username: string; children?: ReactNode; className?: string }) {
  return (
    <Link to={`/${username}`} className={`user-link${className ? ` ${className}` : ""}`} onClick={(e) => e.stopPropagation()}>
      {children ?? username}
    </Link>
  );
}

/** A commit's author or committer: a link to their profile when the server
 *  matched the email to an account, else the name git recorded. */
export function GitPerson({ p }: { p: { name: string; email: string; username?: string | null } }) {
  return p.username ? (
    <UserLink username={p.username} className="git-person">
      {p.name || p.username}
    </UserLink>
  ) : (
    <span title={p.email}>{p.name}</span>
  );
}

/**
 * Who wrote something, linked to their profile; plain text for authors who
 * only exist on the forge it was imported from. `name` shows the display name.
 */
export function AuthorLink({ x, name }: { x: Authored; name?: boolean }) {
  const label = name ? noteAuthor(x) : authorOf(x);
  // bots have no profile page
  return x.author_username && !x.author_bot ? <UserLink username={x.author_username}>{label}</UserLink> : <>{label}</>;
}

/** Who wrote something: their username here, or their name on the forge it was imported from. */
export function authorOf(x: Authored, fallback = "ghost") {
  return x.author_username ?? x.imported_author ?? fallback;
}

/** Who wrote something, as one calls them: `@alice`, on the forge it was imported from too (kept there as
 *  `Alice Martin (@alice)`, or `@alice` alone); else their name. */
export function calledBy(x: Authored) {
  return x.author_username ? `@${x.author_username}` : (x.imported_author?.match(/^(?:.*\()?(@[^\s()]+)\)?$/)?.[1] ?? authorOf(x));
}

/** Display name for comments: name, username, or the imported name. */
export function noteAuthor(x: Authored) {
  return x.author_name || x.author_username || x.imported_author || "ghost";
}

/** Marks content whose author has no account here (it came from an import). */
export function ImportedMark({ x }: { x: Authored }) {
  const { t } = useTranslation();
  return !x.author_username && x.imported_author ? (
    <span className="pill" title={t("marks.imported_hint")}>
      {t("marks.imported")}
    </span>
  ) : null;
}

/** A confidential issue: seen only by Reporters and up, its author and its assignees. */
export function ConfidentialMark() {
  const { t } = useTranslation();
  return (
    <>
      {/* on a phone it follows the title, as one more word of it */}{" "}
      <span className="pill confidential-mark" title={t("marks.confidential_hint")}>
        <Lock size={11} aria-hidden /> {t("marks.confidential")}
      </span>
    </>
  );
}

/** An internal comment: seen only by the project's Reporters and up. */
export function InternalMark() {
  const { t } = useTranslation();
  return (
    <span className="pill internal-mark" title={t("marks.internal_hint")}>
      <EyeOff size={11} aria-hidden /> {t("marks.internal")}
    </span>
  );
}

/** The "Internal comment" checkbox of a comment form; render it only when the viewer may comment internally. */
export function InternalToggle({ checked, onChange, grow }: { checked: boolean; onChange: (checked: boolean) => void; grow?: boolean }) {
  const { t } = useTranslation();
  return (
    <label className={grow ? "check internal-check grow small" : "check small"} title={t("marks.internal_comment_hint")}>
      <input type="checkbox" checked={checked} onChange={(e) => onChange(e.target.checked)} />
      {t("marks.internal_comment")}
    </label>
  );
}

/**
 * Newer and Older under a list that comes page by page (`q` asks for `page`); nothing while it fits on
 * one page (`count` items on this page of `perPage`). The page read stays until the next one is here
 * (`keepPreviousData`), its buttons waiting; it then starts at its top. One that turns out empty (its
 * last row deleted, a full page that was the last) gives way to the last that had rows, else the first.
 * `count` is undefined until the page is known.
 */
export function Pager({ q, page, count, perPage, onPage, labels }: { q: { isPlaceholderData: boolean }; page: number; count: number | undefined; perPage: number; onPage: (p: number) => void; labels?: [string, string] }) {
  const { t } = useTranslation();
  const shown = useListed(q, page);
  const read = useRef(shown);
  useLayoutEffect(() => {
    if (read.current !== shown) window.scrollTo(0, 0);
    read.current = shown;
  }, [shown]);
  const had = useRef(1);
  const rows = q.isPlaceholderData ? undefined : count;
  useEffect(() => {
    if (rows) had.current = page;
    if (rows === 0 && page > 1) return unlessLeft(() => onPage(Math.min(had.current, page - 1)));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [rows, page]);
  const full = (count ?? 0) >= perPage;
  if (shown === 1 && !full) return null;
  const waits = shown !== page;
  return (
    <div className="pager">
      <button className="btn" disabled={waits || page === 1} onClick={() => onPage(page - 1)}>
        {labels?.[0] ?? t("pager.previous")}
      </button>
      <span className="faint small">{t("pager.page", { page: shown })}</span>
      <button className="btn" disabled={waits || !full} onClick={() => onPage(page + 1)}>
        {labels?.[1] ?? t("pager.next")}
      </button>
    </div>
  );
}

/** What a storage quota holds: a bar, then "1.2 GB of 2 GB (60%)", or `says`. One that may well
 *  be full (a cache, a busy machine) says its `tone` itself. */
export function QuotaBar({ used, quota, label, says, tone: given }: { used: number; quota: number; label: string; says?: string; tone?: "plain" | "warn" }) {
  const { t } = useTranslation();
  const pct = quota > 0 ? Math.min(100, Math.round((used / quota) * 100)) : 0;
  const tone = given ?? (pct >= 100 ? "bad" : pct >= 80 ? "warn" : "ok");
  return (
    <div className="quota">
      <div className="quota-head small">
        <span>{label}</span>
        <span className="muted">
          {says ?? t("quota.used", { used: size(used), quota: size(quota), percent: pct })}
        </span>
      </div>
      <div className="quota-bar" role="meter" aria-label={label} aria-valuemin={0} aria-valuemax={quota} aria-valuenow={used} aria-valuetext={says}>
        <span className={tone} style={{ width: `${pct}%` }} />
      </div>
    </div>
  );
}

/** What takes up `total` bytes, the largest first: a bar per part, of the whole, in one grey. */
export function StorageKinds({ parts, total }: { parts: { name: string; to?: string; bytes: number; note?: ReactNode }[]; total: number }) {
  const { t } = useTranslation();
  return (
    <div className="storage-kinds" role="list">
      {[...parts]
        .sort((a, b) => b.bytes - a.bytes)
        .map((k) => {
          const share = k.bytes / total;
          const pct = share < 0.01 ? t("quota.tiny") : t("quota.percent", { percent: Math.round(share * 100) });
          return (
            <div className="storage-kind" role="listitem" key={k.name}>
              <span className="storage-name">{k.to ? <Link to={k.to}>{k.name}</Link> : k.name}</span>
              <span className="storage-bar" role="meter" aria-label={k.name} aria-valuemin={0} aria-valuemax={total} aria-valuenow={k.bytes} aria-valuetext={t("quota.share", { size: size(k.bytes), share: pct, total: size(total) })}>
                {/* a part that holds something stays visible, however small */}
                <span style={{ width: `max(2px, ${(share * 100).toFixed(2)}%)` }} />
              </span>
              <span className="storage-size">
                {size(k.bytes)}
                {k.note && <span className="muted"> · {k.note}</span>}
              </span>
              <span className="storage-pct muted">{pct}</span>
            </div>
          );
        })}
    </div>
  );
}

