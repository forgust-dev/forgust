import { useEffect, useRef, useState, type CSSProperties, type ReactNode, type RefObject } from "react";
import { Link, useLocation, useNavigate } from "react-router-dom";
import { useTranslation } from "react-i18next";
import { ChevronLeft, ChevronRight, Ellipsis } from "lucide-react";
import { ListHead } from "../components/ui";
import { usePrefetch } from "../prefetch";
import { useHeading } from "./heading";
import { useNarrow } from "./media";
import { AddTo, isCurrent, mostPressing, sectionNote, type SideNote } from "./menu";
import { hasSubMenu, nameOf, type Item } from "./navItems";
import { glideTo } from "./scroll";

/*
 * On a small screen (useNarrow) there is no menu at the side. A bar at the bottom has what it lists: a
 * project's sections, an organization's pages, else the main ones (PhoneBar). An entry of several pages
 * shows them over the bar as it is touched (BarMenu): the finger lifts and taps one, or slides to it. So
 * does More, which holds what the bar has no room for. The settings and the admin area have too many pages
 * for that: theirs are a list, at an address of its own (MenuPage).
 */

/** The bar has all the entries up to this many, else the first ones and More for the rest. */
const BAR_SIZE = 5;

/** An entry's note: a dot on its icon, in the note's tone; assistive tech reads it after the entry's name
 *  (Said). */
function BarDot({ note }: { note?: SideNote }) {
  return note ? <span className={`bar-dot ${note.tone ?? "info"}`} aria-hidden="true" /> : null;
}
const Said = ({ note }: { note?: SideNote }) => (note ? <span className="visually-hidden">: {note.text}</span> : null);

/** An entry of the bar that leads to a page, or one of the pages a menu of it shows (`page`, which says its note in
 *  words; `over`: under the finger). */
function BarLink({ item, note, page, over }: { item: Item; note?: SideNote; page?: boolean; over?: boolean }) {
  const { pathname, search } = useLocation();
  const on = isCurrent(item, useHeading());
  const pf = usePrefetch(item.prefetch ?? null, item.to);
  return (
    <Link
      to={item.to}
      {...pf}
      draggable={false}
      data-to={page ? item.to : undefined}
      className={`bottom-bar-item${on ? " active" : ""}${over ? " over" : ""}`}
      aria-current={on ? "page" : undefined}
      title={item.short && item.short !== item.label ? item.label : undefined}
      onClick={(e) => {
        // the page on screen, asked for again: its top
        if (new URL(item.to, window.location.origin).pathname !== new URL(pathname, window.location.origin).pathname) return;
        if (!search) e.preventDefault();
        glideTo(document.body);
      }}
    >
      <span className="bottom-bar-icon">
        {item.icon}
        <BarDot note={note} />
      </span>
      <span className="bottom-bar-label">{item.short ?? item.label}</span>
      {page && note ? <span className={`bar-note ${note.tone ?? "info"}`}>{note.text}</span> : <Said note={note} />}
    </Link>
  );
}

/** Pages listed together, under their heading if they have one. */
type Run = { label?: string; pages: Item[]; adds?: Item["adds"] };

/** Some pages (a section's, the admin area's): first those without a heading of their own, under `label`, then the
 *  others under theirs; one that is added to (`adds`) is there before it has a page. */
function runsOf(pages: Item[], label?: string, adds?: Item["adds"]): Run[] {
  const headings = new Set(pages.flatMap((it) => it.group ?? []).concat(adds?.group ?? []));
  return [{ label, pages: pages.filter((it) => !it.group) }, ...Array.from(headings, (of) => ({ label: of, pages: pages.filter((it) => it.group === of), adds: adds?.group === of ? adds : undefined }))];
}

/** Whether an entry shows its pages over the bar: when it has several, and no page that lists them. */
const opensMenu = (it: Item) => hasSubMenu(it) && !it.listed;

/** A finger that comes and goes faster than this did not choose the page it left the screen on (ms). */
const FLICK_MS = 150;
/** The click of a press comes this long after it at most (ms). */
const CLICK_MS = 400;

/**
 * Which of the bar's menus is open, by its entry's `data-menu`. A press on an entry opens its menu at once: the
 * finger lifts there and the menu stays, to be tapped, or goes on to a page (`over`) and lifts on it, which is a
 * tap on it. Lifted elsewhere, pressed again, or a press anywhere else closes it, and that press does nothing
 * more. Followed on the window: a finger, or a mouse, goes out of the bar, and its click is known before the
 * page hears it (a form with changes not saved stops it to ask first, UnsavedGuard).
 */
function useBarMenu(bar: RefObject<HTMLElement | null>) {
  // (where one is going, not the page on screen: opened while that one comes, a menu stays)
  const heading = useHeading();
  const [open, setOpen] = useState<string | null>(null);
  const [over, setOver] = useState<string | null>(null);
  const shown = useRef(open);
  shown.current = open;
  const press = useRef<{ id: number; key: string; again: boolean; since: number } | null>(null);
  // until when a click is that of a press already answered
  const swallow = useRef(0);
  useEffect(() => setOpen(null), [heading]);
  useEffect(() => {
    const menuOf = (at: Element | null) => at?.closest<HTMLElement>("[data-menu]")?.dataset.menu;
    const under = (e: PointerEvent) => document.elementFromPoint(e.clientX, e.clientY);
    const pageOf = (at: Element | null) => (bar.current?.contains(at) ? at?.closest<HTMLElement>("[data-to]") : null);
    /** its press over, if it is one on an entry */
    const letGo = (e: PointerEvent) => {
      const p = press.current;
      if (p?.id !== e.pointerId) return null;
      press.current = null;
      setOver(null);
      return p;
    };
    const on = {
      pointerdown: (e: PointerEvent) => {
        swallow.current = 0;
        if (!e.isPrimary || e.button !== 0) return;
        const at = e.target as Element;
        const key = menuOf(at);
        if (key) {
          press.current = { id: e.pointerId, key, again: shown.current === key, since: e.timeStamp };
          if (shown.current === key) return;
          setOpen(key);
          // felt where the phone can
          if (navigator.userActivation?.hasBeenActive) navigator.vibrate?.(8);
        } else if (shown.current && !bar.current?.contains(at) && !at.closest(".positioner")) {
          // (no mouse's events after a finger's: a select opens on one, a field takes the focus)
          e.preventDefault();
          setOpen(null);
          // however long the finger stays
          swallow.current = Infinity;
        }
      },
      pointermove: (e: PointerEvent) => {
        if (press.current?.id === e.pointerId) setOver(pageOf(under(e))?.dataset.to ?? null);
      },
      pointerup: (e: PointerEvent) => {
        const p = letGo(e);
        if (!p) return;
        const at = under(e);
        const page = pageOf(at);
        if (page && e.timeStamp - p.since > FLICK_MS) page.click();
        else if (menuOf(at) === p.key ? p.again : !bar.current?.contains(at)) setOpen(null);
        swallow.current = e.timeStamp + CLICK_MS;
      },
      pointercancel: (e: PointerEvent) => {
        const p = letGo(e);
        if (p && !p.again) setOpen(null);
      },
      click: (e: globalThis.MouseEvent) => {
        // (a key's own click, or assistive tech's, has no detail)
        if (e.timeStamp <= swallow.current && e.detail > 0) {
          swallow.current = 0;
          e.preventDefault();
          e.stopPropagation();
        } else if (bar.current?.contains((e.target as Element).closest("a"))) setOpen(null);
      },
      keydown: (e: KeyboardEvent) => {
        if (e.key !== "Escape" || !shown.current) return;
        bar.current?.querySelector<HTMLElement>(`[data-menu="${CSS.escape(shown.current)}"]`)?.focus();
        setOpen(null);
      },
    };
    const each = (what: "addEventListener" | "removeEventListener") => Object.entries(on).forEach(([type, does]) => window[what](type, does as EventListener, true));
    each("addEventListener");
    return () => each("removeEventListener");
  }, []);
  return { open, over, toggle: (key: string) => setOpen(shown.current === key ? null : key) };
}

/** An entry that holds several pages, lit while the page is one of them or while its menu is open, and that menu, over
 *  the bar: its pages side by side, drawn as the bar's entries; those of several runs (More's) a name to a line, the
 *  runs two by two. `from`: where the entry is along the bar, for the menu to grow from it. */
function BarMenu({ id, item, label, holds, runs, notes, from, menu }: { id: string; item: Pick<Item, "label" | "short" | "icon">; label: string; holds: Item[]; runs: Run[]; notes: Record<string, SideNote>; from: number; menu: ReturnType<typeof useBarMenu> }) {
  const heading = useHeading();
  const open = menu.open === id;
  const note = mostPressing(holds.map((it) => sectionNote(it, notes)));
  const most = Math.max(...runs.map((run) => run.pages.length));
  const columns = most > 5 ? Math.ceil(most / 2) : most;
  return (
    <>
      <button type="button" data-menu={id} className={`bottom-bar-item${holds.some((it) => isCurrent(it, heading)) ? " active" : ""}`} aria-expanded={open} onClick={() => menu.toggle(id)}>
        <span className="bottom-bar-icon">
          {item.icon}
          <BarDot note={note} />
        </span>
        <span className="bottom-bar-label">{item.short ?? item.label}</span>
        <Said note={note} />
      </button>
      <div className={`bar-pages${runs.length > 1 ? " more" : ""}${open ? " open" : ""}`} role="group" aria-label={label} inert={!open} style={{ "--columns": columns, "--from": `${from}%` } as CSSProperties}>
        {runs.map((run) => (
          <div key={run.label ?? ""} className="bar-run" role={run.label ? "group" : undefined} aria-label={run.label}>
            {run.label && (
              <div className="bar-run-head">
                <span aria-hidden="true">{run.label}</span>
                {run.adds && <AddTo label={run.adds.label} items={run.adds.items} hidden={!open} />}
              </div>
            )}
            {run.pages.map((it) => (
              <BarLink key={it.to} item={it} page over={menu.over === it.to} note={sectionNote(it, notes)} />
            ))}
          </div>
        ))}
      </div>
    </>
  );
}

/** The bar at the bottom, once there is somewhere to go: an entry leads to its page, or shows those it holds. */
export function PhoneBar({ items, notes, label }: { items: Item[]; notes: Record<string, SideNote>; label: string }) {
  const { t } = useTranslation("nav");
  const bar = useRef<HTMLElement>(null);
  const menu = useBarMenu(bar);
  if (items.length < 2) return null;
  const shown = items.length <= BAR_SIZE ? items : items.filter((it) => !it.more).slice(0, BAR_SIZE - 1);
  const rest = items.filter((it) => !shown.includes(it));
  const count = shown.length + (rest.length ? 1 : 0);
  const from = (i: number) => ((i + 0.5) / count) * 100;
  const several = rest.filter(opensMenu).map((it) => runsOf(it.children!, it.label, it.adds));
  return (
    <nav ref={bar} className="bottom-bar" aria-label={label}>
      {shown.map((it, i) =>
        opensMenu(it) ? (
          <BarMenu key={nameOf(it)} id={nameOf(it)} item={it} label={it.label} holds={[it]} runs={runsOf(it.children!, undefined, it.adds)} notes={notes} from={from(i)} menu={menu} />
        ) : (
          <BarLink key={nameOf(it)} item={it} note={sectionNote(it, notes)} />
        ),
      )}
      {rest.length > 0 && (
        <BarMenu
          id="more"
          item={{ label: t("more"), icon: <Ellipsis size={16} aria-hidden /> }}
          label={t("more_in", { name: label })}
          holds={rest}
          // the sections of one page together, then the others, each under its name, then what these have under a heading of its own
          runs={[{ pages: rest.filter((it) => !opensMenu(it)) }, ...several.map(([own]) => own), ...several.flatMap(([, ...headed]) => headed)]}
          notes={notes}
          from={from(count - 1)}
          menu={menu}
        />
      )}
    </nav>
  );
}

/** Where a page of a listed section (`Item.listed`: the settings, the admin area) leads back to: from one of its pages,
 *  their list; from what one opened there, that page. */
export function upFrom(section: Item | undefined, { pathname, hash }: { pathname: string; hash: string }): Item | undefined {
  if (!section?.listed || !hasSubMenu(section)) return;
  const at = section.children!.find((it) => isCurrent(it, pathname));
  const here = pathname.replace(/\/$/, "");
  // their list itself, but for an address that says a section of the first of them (useMenuPage)
  if (!at || (here === section.to && !hash)) return;
  return here === at.to || here === section.to ? section : at;
}

/** That way back, at the top of the page on a phone. */
export function PhoneBack({ to }: { to: Item | undefined }) {
  if (!to) return null;
  return (
    <Link to={to.to} className="phone-back">
      <ChevronLeft size={16} aria-hidden /> {to.label}
    </Link>
  );
}

/** Whether a settings area opened at its own address (`at`: "") shows the list of its pages: on a phone, which
 *  has no menu beside its first one. That one stays where the address says a section of it (`#storage`), and
 *  where the window gets narrow over it, with what is typed there: at the address of its own (`first`), which
 *  leads back to the list, and asks first when something is not saved. */
export function useMenuPage(at: string, first: string) {
  const narrow = useNarrow();
  const { hash } = useLocation();
  const go = useNavigate();
  const beside = useRef(false);
  const stays = narrow && !at && (!!hash || beside.current);
  useEffect(() => {
    if (at) beside.current = false;
    else if (!narrow) beside.current = true;
    if (stays) go(first + hash, { replace: true });
  }, [at, narrow, stays]);
  return narrow && !at && !stays;
}

/** That list: each page, and what it holds. */
export function MenuPage({ title, pages }: { title: string; pages: Item[] }) {
  return (
    <div className="stack menu-page">
      <ListHead title={title} />
      {runsOf(pages).map((run) => (
        <MenuRun key={run.label ?? ""} label={run.label}>
          {run.pages.map((it) => (
            <Link key={it.to} to={it.to} className="item menu-page-row">
              {it.icon}
              <span className="grow">
                <strong>{it.label}</strong>
                {it.about && <span className="muted small">{it.about}</span>}
              </span>
              <ChevronRight size={16} className="faint" aria-hidden />
            </Link>
          ))}
        </MenuRun>
      ))}
    </div>
  );
}

function MenuRun({ label, children }: { label?: string; children: ReactNode }) {
  if (!label) return <nav className="list rows">{children}</nav>;
  return (
    <section aria-label={label}>
      <h2 className="menu-page-head">{label}</h2>
      <nav className="list rows">{children}</nav>
    </section>
  );
}
