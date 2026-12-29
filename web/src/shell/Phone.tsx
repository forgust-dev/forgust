import { Fragment, useEffect, useLayoutEffect, useRef, useState, type CSSProperties, type MouseEvent, type PointerEvent, type ReactNode, type Ref } from "react";
import { Link, useLocation, useNavigate } from "react-router-dom";
import { useTranslation } from "react-i18next";
import { ChevronLeft, ChevronRight, Ellipsis } from "lucide-react";
import { ListHead, Tabs } from "../components/ui";
import { usePrefetch } from "../prefetch";
import { useHeading } from "./heading";
import { useNarrow } from "./media";
import { AddTo, isCurrent, mostPressing, sectionNote, SideLink, type SideNote } from "./menu";
import { hasSubMenu, type Item } from "./navItems";
import { glideTo } from "./scroll";

/*
 * On a small screen (useNarrow) there is no menu at the side. A bar at the bottom has what it lists: a
 * project's sections, an organization's pages, else the main ones (PhoneBar). A section's own pages are
 * tabs at the top of each of them (PageTabs), or a list where there are too many for tabs, the settings
 * and the admin area (MenuPage). A section held in the bar shows its pages over it, to slide to one (Held).
 */

/** The bar has all the entries up to this many, else the first ones and More for the rest. */
const BAR_SIZE = 6;

/** An entry's note: a dot on its icon, in the note's tone (More's sheet says it in words); assistive tech
 *  reads it after the entry's name (Said). */
function BarDot({ note }: { note?: SideNote }) {
  return note ? <span className={`bar-dot ${note.tone ?? "info"}`} aria-hidden="true" /> : null;
}
const Said = ({ note }: { note?: SideNote }) => (note ? <span className="visually-hidden">: {note.text}</span> : null);

/** An entry of the bar, or a page of the one held (`strip`, `over`: under the finger). */
function BarLink({ item, note, strip, over, holds, onChosen }: { item: Item; note?: SideNote; strip?: boolean; over?: boolean; holds?: boolean; onChosen: () => void }) {
  const { pathname, search } = useLocation();
  const on = isCurrent(item, useHeading());
  const pf = usePrefetch(item.prefetch ?? null, item.to);
  return (
    <Link
      to={item.to}
      {...pf}
      draggable={false}
      data-to={strip ? item.to : undefined}
      data-holds={holds ? item.to : undefined}
      className={`bottom-bar-item${on ? " active" : ""}${over ? " over" : ""}`}
      aria-current={on ? "page" : undefined}
      title={item.short && item.short !== item.label ? item.label : undefined}
      onClick={(e) => {
        onChosen();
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
      <span className="bottom-bar-label">{(!strip && item.short) || item.label}</span>
      <Said note={note} />
    </Link>
  );
}

/** How long a finger stays on an entry before its pages show, as long as a phone's own long press or a little less. */
const HOLD_MS = 350;
/** How far it may go meanwhile, and still be holding it: further, it slides (px). */
const HOLD_SLOP = 10;

type Held = { key: string; label: string; pages: Item[]; from: number };

/**
 * An entry held: its pages show over the bar, and the finger slides to the one it wants. Lifted there, it is
 * a tap on it; lifted without having slid, they stay, to be tapped; anywhere else, they go. `find`: what an
 * entry holds, by its key (`data-holds`). The handlers are the bar's, for all its entries.
 */
function useHold(find: (key: string) => Pick<Held, "label" | "pages"> | undefined) {
  const { pathname } = useLocation();
  const [held, setHeld] = useState<Held | null>(null);
  const [over, setOver] = useState<string | null>(null);
  const press = useRef<{ id: number; x: number; y: number; wait: number; open: boolean; slid: boolean } | null>(null);
  // the click a lift ends with, once it held the entry: not a tap on it
  const swallow = useRef(false);
  const strip = useRef<HTMLElement>(null);
  const close = () => setHeld(null);
  const letGo = () => {
    if (press.current) clearTimeout(press.current.wait);
    press.current = null;
    setOver(null);
  };
  useEffect(close, [pathname]);
  // left open: a press anywhere else closes them, and so does Escape
  useEffect(() => {
    if (!held) return;
    const away = (e: globalThis.PointerEvent) => !strip.current?.contains(e.target as Node) && close();
    const key = (e: KeyboardEvent) => e.key === "Escape" && close();
    window.addEventListener("pointerdown", away);
    window.addEventListener("keydown", key);
    return () => {
      window.removeEventListener("pointerdown", away);
      window.removeEventListener("keydown", key);
    };
  }, [held]);
  // followed on the window: a mouse goes out of the bar, and that click is stopped before the page hears it
  // (a form with changes not saved asks before it is left, UnsavedGuard)
  useEffect(() => {
    const mine = (e: globalThis.PointerEvent) => (press.current?.id === e.pointerId ? press.current : null);
    const under = (e: globalThis.PointerEvent) => document.elementFromPoint(e.clientX, e.clientY)?.closest<HTMLElement>("[data-to]");
    const on = {
      pointerdown: () => {
        swallow.current = false;
      },
      pointermove: (e: globalThis.PointerEvent) => {
        const p = mine(e);
        if (!p) return;
        const far = Math.hypot(e.clientX - p.x, e.clientY - p.y) > HOLD_SLOP;
        if (!p.open) {
          if (far) letGo();
          return;
        }
        if (far) p.slid = true;
        setOver(under(e)?.dataset.to ?? null);
      },
      pointerup: (e: globalThis.PointerEvent) => {
        const p = mine(e);
        if (!p) return;
        letGo();
        if (!p.open) return;
        if (p.slid) {
          under(e)?.click();
          close();
        }
        swallow.current = true;
      },
      pointercancel: (e: globalThis.PointerEvent) => {
        const p = mine(e);
        if (!p) return;
        if (p.open) close();
        letGo();
      },
      click: (e: globalThis.MouseEvent) => {
        // (a key's own click has no detail)
        if (!swallow.current || e.detail === 0) return;
        swallow.current = false;
        e.preventDefault();
        e.stopPropagation();
      },
    };
    const each = (what: "addEventListener" | "removeEventListener") => Object.entries(on).forEach(([type, does]) => window[what](type, does as EventListener, true));
    each("addEventListener");
    return () => {
      each("removeEventListener");
      letGo();
    };
  }, []);
  return {
    held,
    over,
    strip,
    close,
    handlers: {
      onPointerDown: (e: PointerEvent<HTMLElement>) => {
        const entry = (e.target as Element).closest<HTMLElement>("[data-holds]");
        if (!entry || !e.isPrimary || e.button !== 0) return;
        const { x, width } = entry.getBoundingClientRect();
        const bar = e.currentTarget.getBoundingClientRect();
        const key = entry.dataset.holds!;
        const wait = window.setTimeout(() => {
          const what = find(key);
          if (!what || !press.current) return;
          press.current.open = true;
          setHeld({ key, ...what, from: ((x + width / 2 - bar.x) / bar.width) * 100 });
          // felt where the phone can (its own long press is), as the pages come
          if (navigator.userActivation?.hasBeenActive) navigator.vibrate?.(8);
        }, HOLD_MS);
        letGo();
        press.current = { id: e.pointerId, x: e.clientX, y: e.clientY, wait, open: false, slid: false };
      },
      // the phone's own menu of a link, in the place of ours
      onContextMenu: (e: MouseEvent) => {
        if (press.current || swallow.current) e.preventDefault();
      },
    },
  };
}

/** The pages of the entry held, over the bar and drawn as its entries: five on a line, else two lines. */
function HeldPages({ ref, held, over, notes, onChosen }: { ref: Ref<HTMLElement>; held: Held | null; over: string | null; notes: Record<string, SideNote>; onChosen: () => void }) {
  // the last ones stay as they fade
  const [last, setLast] = useState(held);
  if (held && held !== last) setLast(held);
  if (!last) return null;
  const n = last.pages.length;
  return (
    <nav ref={ref} className={`held-pages${held ? " open" : ""}`} aria-label={last.label} inert={!held} style={{ "--columns": n > 5 ? Math.ceil(n / 2) : n, "--from": `${last.from}%` } as CSSProperties}>
      {last.pages.map((it) => (
        <BarLink key={it.to} item={it} strip over={over === it.to} note={sectionNote(it, notes)} onChosen={onChosen} />
      ))}
    </nav>
  );
}

/** More, what holds the entries the bar has no room for. */
const MORE = "more";

/** The bar at the bottom, once there is somewhere to go. More slides up a sheet with the other entries, under the bar, which stays:
 *  tapped again, More closes it, and so do the dimmed page, Escape and a page chosen. */
export function PhoneBar({ items, notes, label }: { items: Item[]; notes: Record<string, SideNote>; label: string }) {
  const { t } = useTranslation("nav");
  const { pathname } = useLocation();
  const [more, setMore] = useState(false);
  const moreBtn = useRef<HTMLButtonElement>(null);
  const sheet = useRef<HTMLDivElement>(null);
  const fits = items.length <= BAR_SIZE;
  const shown = fits ? items : items.slice(0, BAR_SIZE - 1);
  const rest = items.slice(shown.length);
  const others = t("more_in", { name: label });
  const { held, over, strip, close, handlers } = useHold((key) => {
    if (key === MORE) return { label: others, pages: rest };
    const it = shown.find((it) => it.to === key);
    return it && { label: it.label, pages: it.children ?? [] };
  });
  useEffect(() => setMore(false), [pathname]);
  useEffect(() => {
    if (held) setMore(false);
  }, [held]);
  useEffect(() => {
    if (!more) return;
    sheet.current?.querySelector<HTMLElement>(".side-link")?.focus();
    const key = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      setMore(false);
      moreBtn.current?.focus();
    };
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  }, [more]);
  if (items.length < 2) return null;
  // More's dot: the most pressing note of the sections it holds
  const restNote = mostPressing(rest.map((it) => sectionNote(it, notes)));
  return (
    <>
      {rest.length > 0 && (
        <>
          <div className={`more-scrim${more ? " open" : ""}`} onClick={() => setMore(false)} aria-hidden="true" />
          <div ref={sheet} id="more-sheet" className={`more-sheet${more ? " open" : ""}`} role="dialog" aria-label={others} inert={!more}>
            <span className="more-sheet-grip" aria-hidden="true" />
            <h2 className="more-sheet-title">{others}</h2>
            <nav className="side-items" aria-label={others}>
              {rest.map((it, i) => (
                <Fragment key={it.to + it.label}>
                  {/* the project's own management (Members, Settings) after a rule */}
                  {it.bottom && i > 0 && !rest[i - 1].bottom && <span className="more-sheet-rule" aria-hidden="true" />}
                  <SideLink item={it} collapsed={false} onNavigate={() => setMore(false)} note={sectionNote(it, notes)} />
                </Fragment>
              ))}
            </nav>
          </div>
        </>
      )}
      <HeldPages ref={strip} held={held} over={over} notes={notes} onChosen={close} />
      <nav className="bottom-bar" aria-label={label} {...handlers}>
        {shown.map((it) => (
          <BarLink key={it.to + it.label} item={it} note={sectionNote(it, notes)} holds={hasSubMenu(it)} onChosen={() => setMore(false)} />
        ))}
        {rest.length > 0 && <MoreButton ref={moreBtn} rest={rest} note={restNote} open={more} onClick={() => setMore(!more)} />}
      </nav>
    </>
  );
}

/** The bar's More, lit while the page is one of the sections it holds, or its sheet is open. */
function MoreButton({ ref, rest, note, open, onClick }: { ref: Ref<HTMLButtonElement>; rest: Item[]; note?: SideNote; open: boolean; onClick: () => void }) {
  const { t } = useTranslation("nav");
  const heading = useHeading();
  const on = open || rest.some((it) => isCurrent(it, heading));
  return (
    <button ref={ref} type="button" data-holds={MORE} className={`bottom-bar-item${on ? " active" : ""}`} aria-expanded={open} aria-controls="more-sheet" onClick={onClick}>
      <span className="bottom-bar-icon">
        <Ellipsis size={16} aria-hidden />
        <BarDot note={note} />
      </span>
      <span className="bottom-bar-label">{t("more")}</span>
      <Said note={note} />
    </button>
  );
}

/** Where a page is among its section's: `tabs`, one of them, which the others stand beside; else `up`, what
 *  leads back to them (one of the settings' pages, to their list; what one opened from it, to that page).
 *  Nothing on what is opened from a list one goes through (an issue, a pipeline), nor on a page alone. */
export type Place = { tabs: Item; at: Item } | { up: { to: string; label: string } };
export function placeOf(section: Item | undefined, { pathname, hash }: { pathname: string; hash: string }): Place | null {
  if (!section || !hasSubMenu(section)) return null;
  const at = section.children!.find((it) => isCurrent(it, pathname));
  if (!section.listed) return at && (at.page ?? /./).test(pathname) ? { tabs: section, at } : null;
  const here = pathname.replace(/\/$/, "");
  // their list itself, but for an address that says a section of the first of them (useMenuPage)
  if (!at || (here === section.to && !hash)) return null;
  return { up: here === at.to || here === section.to ? section : at };
}

/** The top of a page on a phone (placeOf): its section's pages as tabs, in place of its title, which the one lit
 *  says, or the way back to their list. */
export function PhoneHead({ place, notes }: { place: Place | null; notes: Record<string, SideNote> }) {
  if (!place) return null;
  if ("tabs" in place) return <PageTabs section={place.tabs} at={place.at} notes={notes} />;
  return (
    <Link to={place.up.to} className="phone-back">
      <ChevronLeft size={16} aria-hidden /> {place.up.label}
    </Link>
  );
}

function PageTabs({ section, at, notes }: { section: Item; at: Item; notes: Record<string, SideNote> }) {
  const { i18n } = useTranslation();
  const box = useRef<HTMLDivElement>(null);
  // the one lit in view, what is on its sides too, where they are wider than the screen
  useLayoutEffect(() => {
    const tabs = box.current?.querySelector(".tabs");
    const lit = tabs?.querySelector(".active");
    if (!tabs || !lit) return;
    const [a, b] = [tabs.getBoundingClientRect(), lit.getBoundingClientRect()];
    tabs.scrollLeft += b.left - a.left - (a.width - b.width) / 2;
  }, [at.to, i18n.language]);
  const { adds } = section;
  return (
    <div className="page-tabs" ref={box}>
      <Tabs
        label={section.label}
        items={section.children!.map((it) => ({
          to: it.to,
          on: it === at,
          label: (
            <>
              {it.label}
              {notes[it.to] && <span className={`dot ${notes[it.to].tone ?? "info"}`} aria-hidden="true" />}
              <Said note={notes[it.to]} />
            </>
          ),
        }))}
      >
        {adds && <AddTo label={adds.label} items={adds.items} hidden={false} />}
      </Tabs>
    </div>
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
  // in runs under their heading (the admin area's), as the menu has them
  const runs = pages.reduce<{ label?: string; pages: Item[] }[]>((runs, it) => {
    const last = runs.at(-1);
    if (last && last.label === it.group) last.pages.push(it);
    else runs.push({ label: it.group, pages: [it] });
    return runs;
  }, []);
  return (
    <div className="stack menu-page">
      <ListHead title={title} />
      {runs.map((run) => (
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
