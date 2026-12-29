import { memo, useEffect, useRef, useState } from "react";
import { Link, matchPath, useLocation } from "react-router-dom";
import { useTranslation } from "react-i18next";
import { useQuery } from "../api/query";
import { Plus } from "lucide-react";
import { api, filesLink, type S } from "../api/client";
import { closable, daysUntil, nextDue } from "../dates";
import { useSession } from "../session";
import { attentionQuery, usePrefetch } from "../prefetch";
import { Menu as DropMenu, type MenuItem } from "../components/controls";
import type { Item } from "./navItems";
import { useHeading } from "./heading";
import { useUserEvents } from "./live";
import { loadDrafts } from "../pages/project/ide/store";

// What the menu at the side (Shell.tsx) and a phone's bar (Phone.tsx) share: an entry, and what it
// says of its page now.

/** Whether the page is in what an entry leads to: its own pattern, else its address. */
export function isCurrent(item: Item, pathname: string) {
  return item.match ? item.match.test(pathname) : !!matchPath({ path: item.to, end: !!item.end }, pathname);
}

/** Where the page is in a project's menu: its section, and which of the section's own pages. */
export function sectionOf(items: Item[], pathname: string): { section?: Item; tab?: Item } {
  const section = items.find((it) => isCurrent(it, pathname));
  return { section, tab: section?.children?.find((c) => isCurrent(c, pathname)) };
}

/** What an entry says under its name: only what matters there, a failure, something that
 *  waits, a risk, a date close by, work given to you or left in the web IDE; most entries
 *  say nothing. */
export type SideNote = { text: string; tone?: "danger" | "warn" };

/** The most pressing of some notes (a failure, then what waits, then the rest), the first
 *  among equals. */
export function mostPressing(list: (SideNote | undefined)[]): SideNote | undefined {
  const rank = (n: SideNote) => (n.tone === "danger" ? 0 : n.tone === "warn" ? 1 : 2);
  return list.filter((n): n is SideNote => !!n).sort((a, b) => rank(a) - rank(b))[0];
}

/** A section's note in the project's menu: the most pressing of its pages'. */
export function sectionNote(section: Item, notes: Record<string, SideNote>): SideNote | undefined {
  return mostPressing([section.to, ...(section.children ?? []).map((c) => c.to)].map((to) => notes[to]));
}

/** How long the menu's notes wait for the slowest of them before showing those in. */
const NOTES_WAIT_MS = 1500;
/** How long, at most, notes all in wait for the browser to be idle before they show. */
const NOTES_IDLE_MS = 300;
/** How old the notes may be when the page changes inside the project before they are read again. */
const NOTE_FRESH_MS = 10_000;

/**
 * The notes of a project's pages, by the address of the entry that says it (`Item.to`).
 * Each only where its page is in the menu, with the key its own page uses: one request between
 * them. The web IDE's work is said under Files, where Clone opens it, and read again on leaving it.
 */
export function useSideNotes(p: S["ProjectDetail"] | null, ref: string, sections: Item[]): Record<string, SideNote> {
  const { t } = useTranslation("nav");
  const { user } = useSession();
  const { pathname } = useLocation();
  const id = p?.id ?? 0;
  const main = p?.default_branch ?? "main";
  const web = p ? `/${p.full_path}` : "";
  const listed = (to: string) => sections.some((it) => it.to === to || it.children?.some((c) => c.to === to));
  const filesTo = filesLink(web, ref);
  // what needs attention, in one answer, each part only for whoever may read its list (the
  // server's rule); asked on every page of the project: its menu shows the notes, and on a phone
  // its bar. Read again after a write to the project (main.tsx), on a CI event (useCiLive), once a
  // push of yours is kept (the pages offer its merge request), and on a page change once it is a
  // little old, so a note never says what the page no longer does
  const attention = useQuery({ ...attentionQuery(id), enabled: !!p });
  const { dataUpdatedAt, refetch } = attention;
  useUserEvents((ev) => {
    if (ev.type === "pushed" && ev.project_id === id) void refetch();
  });
  useEffect(() => {
    if (dataUpdatedAt && Date.now() - dataUpdatedAt > NOTE_FRESH_MS) void refetch();
  }, [pathname]);
  // what the web IDE keeps of this ref in this browser, not committed yet
  const inIde = /\/-\/ide(\/|$)/.test(pathname);
  const drafts = useQuery({
    queryKey: ["ide-drafts", user?.id, id, ref, inIde],
    queryFn: () => loadDrafts({ userId: user!.id, projectId: id, ref }),
    enabled: !!p && listed(filesTo) && !!user && !!p.can_write_repository,
  });
  // they come in together, once both have answered (or after NOTES_WAIT_MS)
  const waiting = attention.isLoading || drafts.isLoading;
  const [late, setLate] = useState(false);
  useEffect(() => {
    setLate(false);
    if (!waiting) return;
    const t = setTimeout(() => setLate(true), NOTES_WAIT_MS);
    return () => clearTimeout(t);
  }, [id, waiting]);
  // A project whose notes had to be waited for shows them once the browser is idle: the page
  // that came with them is drawn by then, and their arrival plays on a quiet main thread (drawn
  // in the same frames, it stalled, then jumped). One whose notes are known shows them at once.
  const [calm, setCalm] = useState({ id, calm: !waiting });
  if (calm.id !== id) setCalm({ id, calm: !waiting });
  const ready = !waiting || late;
  useEffect(() => {
    if (calm.calm || !ready) return;
    const done = () => setCalm({ id, calm: true });
    if (window.requestIdleCallback) {
      const h = window.requestIdleCallback(done, { timeout: NOTES_IDLE_MS });
      return () => window.cancelIdleCallback(h);
    }
    const t = window.setTimeout(done, 80);
    return () => window.clearTimeout(t);
  }, [calm, ready, id]);
  // while one is asked again later (leaving the web IDE), the notes shown stay
  const held = useRef<{ id: number; notes: Record<string, SideNote> }>(null);
  const notes: Record<string, SideNote> = {};
  if (!p) return notes;
  if (!ready || (calm.id === id && !calm.calm)) return held.current?.id === id ? held.current.notes : notes;
  const a = attention.data;
  // a note only on an entry the menu has
  const note = (to: string, n: SideNote) => {
    if (listed(to)) notes[to] = n;
  };
  if (a?.default_branch_failed) note(`${web}/-/pipelines`, { text: t("notes.failed", { name: main }), tone: "danger" });
  if (a?.production) note(`${web}/-/environments`, a.production.status === "failed" ? { text: t("notes.failed", { name: a.production.name }), tone: "danger" } : { text: t("notes.waits", { name: a.production.name }), tone: "warn" });
  const c = a?.findings;
  if (c && c.critical + c.high > 0) note(`${web}/-/security`, { text: [c.critical > 0 && t("notes.critical", { count: c.critical }), c.high > 0 && t("notes.high", { count: c.high })].filter(Boolean).join(" · ") });
  // the milestone due first with work left: once it is two weeks away, or late; one with
  // nothing left can be closed
  const next = nextDue(a?.milestones ?? [], (m) => m.left);
  const days = next ? daysUntil(next.due_date) : Infinity;
  if (next && closable(next.due_date, next.left, next.done)) note(`${web}/-/milestones`, { text: t("notes.can_be_closed", { name: next.title }) });
  else if (next && days < 0) note(`${web}/-/milestones`, { text: t("notes.late", { name: next.title }), tone: "warn" });
  else if (next && days <= 14) note(`${web}/-/milestones`, { text: days === 0 ? t("notes.today", { name: next.title }) : days === 1 ? t("notes.tomorrow", { name: next.title }) : t("notes.in_days", { name: next.title, count: days }) });
  if (a && a.assigned_issues > 0) note(`${web}/-/issues`, { text: t("notes.assigned", { count: a.assigned_issues }) });
  if (a && a.review_requests > 0) note(`${web}/-/merge_requests`, { text: t("notes.to_review", { count: a.review_requests }), tone: "warn" });
  // a schedule still on, whose last run failed: nobody watches it run (one may have no name)
  const broken = a?.failed_schedules ?? [];
  if (broken.length) note(`${web}/-/pipeline_schedules`, { text: broken.length > 1 || !broken[0] ? t("notes.failed_count", { count: broken.length }) : t("notes.failed", { name: broken[0] }), tone: "danger" });
  const files = drafts.data ? Object.keys(drafts.data.drafts).length : 0;
  if (files > 0) note(filesTo, { text: t("notes.not_committed", { count: files }), tone: "warn" });
  held.current = { id, notes };
  return notes;
}

/** How long a note that goes takes to leave the page: its fade, then its entry closing (styles.css). */
const NOTE_OUT_MS = 320;

/**
 * The note an entry shows, and how it moves. One there when the entry came (a menu that slides
 * in, a project whose notes are known) is part of it: no motion. One that comes while the entry
 * shows opens it (`in`). One that goes fades, and its entry closes, before it leaves the page
 * (`out`); another coming meanwhile takes its place.
 */
function useNoteMotion(note: SideNote | undefined): { shown?: SideNote; motion?: "in" | "out" } {
  // the entry showed without a note: the next one comes in
  const [bare, setBare] = useState(!note);
  const [kept, setKept] = useState(note);
  const [out, setOut] = useState(false);
  const same = note?.text === kept?.text && note?.tone === kept?.tone;
  if (note && (!same || out)) {
    setKept(note);
    setOut(false);
  } else if (!note && kept && !out) setOut(true);
  else if (!note && !kept && !bare) setBare(true);
  useEffect(() => {
    if (!out) return;
    const t = setTimeout(() => {
      setKept(undefined);
      setOut(false);
      setBare(true);
    }, NOTE_OUT_MS);
    return () => clearTimeout(t);
  }, [out]);
  if (note) return { shown: note, motion: bare ? "in" : undefined };
  return out ? { shown: kept, motion: "out" } : {};
}

/** A name, and the group it is in where another entry has the same name. */
export const Named = ({ item }: { item: Pick<Item, "label" | "owner"> }) => (
  <>
    {item.label}
    {item.owner && <span className="item-owner">{item.owner}</span>}
  </>
);

/** An entry of the menu. A section with pages of its own (hasSubMenu) slides the menu to
 *  them as it opens the first one (useSubMenu). `note`: what matters there now
 *  (useSideNotes), a line under its name, and on the folded rail a dot on its icon. */
export function SideLink(entry: SideEntryProps) {
  // a click draws again the two entries it changes, not the whole menu
  return <SideEntry {...entry} on={isCurrent(entry.item, useHeading())} />;
}
type SideEntryProps = { item: Item; collapsed: boolean; onNavigate?: (e: React.MouseEvent) => void; note?: SideNote };

const SideEntry = memo(function SideEntry({ item, collapsed, onNavigate, note: asked, on }: SideEntryProps & { on: boolean }) {
  const pf = usePrefetch(item.prefetch ?? null, item.to);
  const name = item.title ?? item.label;
  const { shown: note, motion } = useNoteMotion(asked);
  return (
    <Link
      to={item.to}
      aria-current={on ? "page" : undefined}
      {...pf}
      onClick={onNavigate}
      title={collapsed ? (note ? `${name}: ${note.text}` : name) : item.title}
      className={`side-link${note ? " has-note" : ""}${motion ? ` note-${motion}` : ""}${on ? " active" : ""}`}
    >
      {item.icon}
      {note && <span className={`side-dot ${note.tone ?? "info"}`} aria-hidden="true" />}
      {/* kept while folded: the sidebar clips and fades them (styles.css) */}
      {note ? (
        <span className="side-text grow" key="noted">
          <span className="side-label">{item.label}</span>
          <span className="side-label side-note">
            {note.tone && <span className={`dot ${note.tone}`} aria-hidden="true" />}
            <span className="ellipsis">{note.text}</span>
          </span>
        </span>
      ) : (
        <span className="side-label grow" key="plain">
          <Named item={item} />
        </span>
      )}
      {item.count != null && item.count > 0 && <span className="side-label count">{item.count}</span>}
    </Link>
  );
});

/** The "+" of a group one adds to, at the end of its heading (which assistive tech does not read: it
 *  says what it does). Out of reach while the menu is folded, out of sight. */
export function AddTo({ label, items, hidden }: { label: string; items: MenuItem[]; hidden: boolean }) {
  return (
    <span className="side-add" inert={hidden}>
      <DropMenu
        title={label}
        items={items}
        trigger={
          <button type="button" className="icon-btn small-icon" title={label} aria-label={label}>
            <Plus size={15} />
          </button>
        }
      />
    </span>
  );
}

/** This server's version and the latest release, for administrators (Admin > Settings turns the check off). */
export function useUpdateStatus() {
  const { user } = useSession();
  const q = useQuery({
    queryKey: ["admin-update"],
    queryFn: () => api.get<S["UpdateStatus"]>("/admin/update"),
    enabled: !!user?.is_admin,
    staleTime: 3_600_000,
  });
  return user?.is_admin ? q.data : undefined;
}

/** The bottom of the sidebar, and of the admin area's list on a phone, for administrators: this server's version, and a
 *  newer one. */
export function SideVersion() {
  const { t } = useTranslation("nav");
  const status = useUpdateStatus();
  if (!status) return null;
  const title = t("update.tip", { version: status.available });
  return (
    <div className="side-version">
      <span>v{status.current}</span>
      {status.available &&
        (status.url ? (
          <a href={status.url} target="_blank" rel="noreferrer" title={title}>
            <span className="dot" />
            {t("update.title")}
          </a>
        ) : (
          <span title={title}>{t("update.title")}</span>
        ))}
    </div>
  );
}
