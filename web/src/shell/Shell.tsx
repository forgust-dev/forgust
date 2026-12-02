import { Fragment, startTransition, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactElement, type ReactNode } from "react";
import { Menu as BMenu } from "@base-ui/react/menu";
import { Link, NavLink, matchPath, useLocation } from "react-router-dom";
import { useQuery } from "@tanstack/react-query";
import {
  AlertTriangle,
  UserCheck,
  Info,
  X,
  ChevronLeft,
  ChevronsLeft,
  ChevronsRight,
  ChevronsUpDown,
  Compass,
  Ellipsis,
  FolderGit2,
  Home,
  KeyRound,
  LogOut,
  Menu,
  Monitor,
  Moon,
  Plus,
  Search,
  Settings,
  Shield,
  Sun,
  User,
} from "lucide-react";
import { api, filesLink, qs, type S } from "../api/client";
import { useSession, wasSignedIn } from "../session";
import { useToast } from "./toast";
import { usePref, useTheme } from "./theme";
import { openPalette } from "./palette";
import { useNav, useSettleNav, useSideView, type Area, type Nav } from "./nav";
import { HoverCards } from "../components/HoverCards";
import { Avatar, FrameNames, Spinner, Tile } from "../components/ui";
import { ResendLink } from "../components/ResendLink";
import { Logo } from "../components/Logo";
import { fetchers, keys, useMyGroups, useMyProjects, usePrefetch, useStarred, useWork, type PrefetchTarget } from "../prefetch";
import { useRecentProjects, useRememberProject, type RecentProject } from "./recent";
import { ADMIN_ICONS, PROFILE_ICONS, areaItems, groupItems, hasSubMenu, newItems, projectItems, type Item } from "./navItems";
import { IS_MAC, MOD } from "./platform";
import { ADMIN_PAGES } from "../pages/adminPages";
import { PROFILE_PAGES } from "../pages/profilePages";
import { InboxBell } from "../components/Inbox";
import { loadDrafts } from "../pages/project/ide/store";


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

/** An entry of the menu. A section with pages of its own (hasSubMenu) slides the menu to
 *  them as it opens the first one (useSubMenu). `note`: what matters there now
 *  (useSideNotes), a line under its name, and on the folded rail a dot on its icon. */
function SideLink({ item, collapsed, onNavigate, note: asked }: { item: Item; collapsed: boolean; onNavigate: (e: React.MouseEvent) => void; note?: SideNote }) {
  const loc = useLocation();
  const active = item.match ? item.match.test(loc.pathname) : undefined;
  const pf = usePrefetch(item.prefetch ?? null);
  const name = item.title ?? item.label;
  const { shown: note, motion } = useNoteMotion(asked);
  return (
    <NavLink
      to={item.to}
      end={item.end}
      {...pf}
      onClick={onNavigate}
      title={collapsed ? (note ? `${name}: ${note.text}` : name) : item.title}
      className={({ isActive }) => `side-link${note ? " has-note" : ""}${motion ? ` note-${motion}` : ""} ${(active ?? isActive) ? "active" : ""}`}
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
          {item.label}
        </span>
      )}
      {item.count != null && item.count > 0 && <span className="side-label count">{item.count}</span>}
    </NavLink>
  );
}

/** A titled run of entries under the main ones (recent projects, organizations);
 *  folded, its title becomes a short rule above its tiles. */
function SideGroup({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="side-group" role="group" aria-label={label}>
      <div className="side-heading" aria-hidden="true">
        <span className="side-label">{label}</span>
      </div>
      {children}
    </div>
  );
}

/** Shown in the sidebar under each heading. */
const SIDE_GROUP_MAX = 5;

/** The projects you opened last, then (to fill up) your latest active ones; archived
 *  ones left out (one that is gone leaves the list when its address is not found). */
function recentItems(recent: RecentProject[], mine: S["MyProject"][] | undefined, skip: number[] = []): Item[] {
  const fresh = new Map((mine ?? []).map((p) => [p.id, p]));
  const seen = new Set<number>(skip);
  const out: Item[] = [];
  for (const p of [...recent.map((r) => fresh.get(r.id) ?? r), ...(mine ?? [])]) {
    if (seen.has(p.id) || out.length >= SIDE_GROUP_MAX || ("archived" in p && p.archived)) continue;
    seen.add(p.id);
    out.push({ to: `/${p.full_path}`, label: p.name, title: p.full_path, icon: <Tile name={p.name} src={p.avatar_url} />, prefetch: { kind: "project", id: p.id, path: p.full_path } });
  }
  return out;
}

/** A project as an entry of the switcher's lists. */
const projectItem = (p: S["ProjectDto"]): Item => ({ to: `/${p.full_path}`, label: p.name, title: p.full_path, icon: <Tile name={p.name} src={p.avatar_url} />, prefetch: { kind: "project", id: p.id, path: p.full_path } });

/** What the sidebar shows: the main menu (0), or a group or a project, the deeper the
 *  more groups it sits in, and one deeper a project section's own pages (`sub`). Going
 *  deeper slides the menu in from the right, back up from the left, and across (a sibling,
 *  another project) it fades in. Pending (no menu yet), it just shows. `scope`: what a
 *  sub-menu belongs to; between two scopes their `base` depths are compared. */
function levelOf(nav: Nav, area: Area | null, sub?: string): { key: string; depth: number; scope: string; base: number } {
  const at = (key: string, depth: number) => ({ key, depth, scope: key, base: depth });
  if (nav.kind === "project") {
    const base = 1 + nav.project.ancestors.length;
    const scope = `project-${nav.project.id}`;
    return { key: sub ? `${scope}-${sub}` : scope, depth: sub ? base + 1 : base, scope, base };
  }
  if (nav.kind === "group") return at(`group-${nav.group.id}`, 1 + nav.group.ancestors.length);
  if (area) return at(area, 1);
  if (nav.kind === "pending") return at("pending", 0);
  return at("global", 0);
}

/**
 * Which section's own pages the sidebar shows (a sub-menu), in a project. It is kept, not
 * read from the address: a project's home is also Code's Files page, and it shows the
 * project's menu when the project is opened, Code's once Code is chosen. So:
 * - choosing a section with pages of its own (`openSub`) opens its first one and its menu;
 * - Back (`back`) shows the project's menu again, the page staying;
 * - any other way to a page (a link, the palette, Back in the browser) keeps the menu while
 *   the page is in its section, and else opens the section's own, but on the project's home.
 * It changes only on a page of the project the frame shows: on the way to another one (its
 * context still loading), it stays.
 */
function useSubMenu(nav: Nav) {
  const { pathname } = useLocation();
  const p = nav.kind === "project" ? nav.project : null;
  const ref = nav.kind === "project" ? (nav.ref ?? nav.project.default_branch ?? "main") : "main";
  const items = useMemo(() => (p ? projectItems(p, ref) : []), [p, ref]);
  const web = p ? `/${p.full_path}` : "";
  const inside = !!p && (pathname === web || pathname.startsWith(`${web}/`));
  const route = inside ? items.find((it) => isCurrent(it, pathname)) : undefined;
  const key = `${p?.id ?? 0}:${pathname}`;
  // `closed`: the section's pages Back left on this page (the page keeps their names, useFrameNames)
  const [st, setSt] = useState<{ key: string; project: number; open: string | null; closed: string | null }>({ key: "", project: 0, open: null, closed: null });
  if (p && inside && st.key !== key) {
    // the project's own address is its Overview, which has no pages of its own: the project's menu
    const keep = st.project === p.id && st.open != null && route?.label === st.open;
    setSt({ key, project: p.id, open: keep ? st.open : hasSubMenu(route) ? route!.label : null, closed: null });
  }
  const find = (label: string | null) => (p && st.project === p.id && label ? (items.find((it) => it.label === label && hasSubMenu(it)) ?? null) : null);
  return {
    route,
    open: find(st.open),
    closed: find(st.closed),
    openSub: (label: string) => {
      if (p) setSt({ key, project: p.id, open: label, closed: null });
    },
    back: () => {
      if (p) setSt({ key, project: p.id, open: null, closed: st.open });
    },
  };
}
type SubMenu = ReturnType<typeof useSubMenu>;

/** A level shown less than this is left without a slide: changes in quick succession don't slide one after the other. */
const SETTLED_MS = 400;

/** How long the first menu waits for its lists, to come in one piece (Sidebar). */
const MENU_WAIT_MS = 300;

/** What the sidebar and the top bar's card are about: the page's context, the one shown
 *  kept while the next page loads (useSideView), and the area its address opens: the
 *  admin area and your settings open their own menu, as a project does. */
function useShellView() {
  const { user } = useSession();
  const loc = useLocation();
  return useSideView((n) =>
    (n.kind !== "global" && n.kind !== "pending") || !user
      ? null
      : user.is_admin && /^\/admin(\/|$)/.test(loc.pathname)
        ? "admin"
        : /^\/profile(\/|$)/.test(loc.pathname)
          ? "settings"
          : null,
  );
}

/** A destination in the switcher: prefetched when it is pointed at or reached by keyboard. */
function SwitchLink({ to, icon, label, title, prefetch, onNavigate }: { to: string; icon: ReactNode; label: string; title?: string; prefetch?: PrefetchTarget; onNavigate: () => void }) {
  const pf = usePrefetch(prefetch ?? null);
  return (
    <BMenu.LinkItem className="dropdown-item" closeOnClick render={<Link to={to} />} title={title} {...pf} onClick={onNavigate}>
      {icon}
      <span className="ellipsis">{label}</span>
    </BMenu.LinkItem>
  );
}

/**
 * The card of the project or group you are in, at the top left of the top bar: its tile,
 * the groups it sits in and its name. It opens a menu to go elsewhere without going back
 * first: home, the groups above it, the projects you starred, your recent projects (this one
 * left out of both), the search.
 */
function ContextSwitcher({
  tile,
  name,
  ancestors,
  title,
  projectId,
  onNavigate,
}: {
  tile: ReactNode;
  name: string;
  ancestors: S["Breadcrumb"][];
  title: string;
  projectId?: number;
  onNavigate: () => void;
}) {
  const { user } = useSession();
  const [open, setOpen] = useState(false);
  const recent = useRecentProjects(user?.id);
  // your latest active projects fill the list up: asked for once it opens
  const mine = useMyProjects("", !!user && open);
  // the ones you starred come first, each project in one list only: known before it opens,
  // so that none moves from one list to the other under the pointer
  const stars = useStarred(!!user);
  const starred = (stars.data ?? []).filter((p) => p.id !== projectId && !p.archived).slice(0, SIDE_GROUP_MAX);
  const recents = recentItems(
    recent.filter((r) => r.id !== projectId),
    mine.data?.filter((p) => p.id !== projectId),
    starred.map((p) => p.id),
  );
  // the search opens once the menu has closed: focus goes to its field, not back here
  const toSearch = useRef(false);
  return (
    <BMenu.Root
      modal={false}
      open={open}
      onOpenChange={(o) => {
        // reset when it opens again: the close asks for it (finalFocus) after it completes
        if (o) toSearch.current = false;
        setOpen(o);
      }}
      onOpenChangeComplete={(o) => {
        if (!o && toSearch.current) openPalette();
      }}
    >
      <BMenu.Trigger className="top-context" title={title}>
        <span className="top-context-tile" aria-hidden="true">
          {tile}
        </span>
        {ancestors.length > 0 && <span className="top-context-ns">{ancestors.map((a) => a.name).join(" / ")} /</span>}
        <span className="top-context-name">{name}</span>
        <ChevronsUpDown size={14} className="top-context-chevron" aria-hidden />
      </BMenu.Trigger>
      <BMenu.Portal>
        <BMenu.Positioner className="positioner" side="bottom" align="start" sideOffset={6}>
          <BMenu.Popup className="dropdown switcher-menu" finalFocus={() => !toSearch.current}>
            <SwitchLink to="/" icon={<Home size={15} />} label="Home" onNavigate={onNavigate} />
            {/* the groups it sits in, from the top: the breadcrumbs start after the card */}
            {ancestors.map((a) => (
              <SwitchLink key={a.id} to={`/${a.full_path}`} icon={<Tile name={a.name} group />} label={a.name} title={a.full_path} onNavigate={onNavigate} />
            ))}
            {starred.length > 0 && (
              <>
                <BMenu.Separator className="dropdown-sep" />
                <BMenu.Group>
                  <BMenu.GroupLabel className="select-label">Starred</BMenu.GroupLabel>
                  {starred.map(projectItem).map((it) => (
                    <SwitchLink key={it.to} to={it.to} icon={it.icon} label={it.label} title={it.title} prefetch={it.prefetch} onNavigate={onNavigate} />
                  ))}
                </BMenu.Group>
              </>
            )}
            {recents.length > 0 && (
              <>
                <BMenu.Separator className="dropdown-sep" />
                <BMenu.Group>
                  <BMenu.GroupLabel className="select-label">Recent projects</BMenu.GroupLabel>
                  {recents.map((it) => (
                    <SwitchLink key={it.to} to={it.to} icon={it.icon} label={it.label} title={it.title} prefetch={it.prefetch} onNavigate={onNavigate} />
                  ))}
                </BMenu.Group>
              </>
            )}
            <BMenu.Separator className="dropdown-sep" />
            <BMenu.Item
              className="dropdown-item"
              onClick={() => {
                toSearch.current = true;
                onNavigate();
              }}
            >
              <Search size={15} />
              <span className="grow">Search…</span>
              <kbd>{IS_MAC ? "⌘K" : "Ctrl K"}</kbd>
            </BMenu.Item>
          </BMenu.Popup>
        </BMenu.Positioner>
      </BMenu.Portal>
    </BMenu.Root>
  );
}

/** The top bar's card (ContextSwitcher) for the project or group the page is in, kept
 *  while the next page loads, as the sidebar keeps its menu. */
function TopContext({ onNavigate }: { onNavigate: () => void }) {
  const { user } = useSession();
  const { nav, area } = useShellView();
  if (nav.kind === "project") {
    const p = nav.project;
    return <ContextSwitcher tile={<Tile name={p.name} src={p.avatar_url} />} name={p.name} ancestors={p.ancestors} title={p.full_path} projectId={p.id} onNavigate={onNavigate} />;
  }
  if (nav.kind === "group") {
    const g = nav.group;
    return <ContextSwitcher tile={<Tile name={g.name} src={g.avatar_url} group />} name={g.name} ancestors={g.ancestors} title={g.full_path} onNavigate={onNavigate} />;
  }
  if (area === "admin") return <AreaCard tile={<span className="tile area-tile"><Shield size={13} /></span>} name="Admin area" short="Admin" title="The instance's administration" />;
  if (area === "settings" && user) return <AreaCard tile={<Avatar name={user.name || user.username} src={user.avatar_url} />} name="Your settings" short="Settings" title={`@${user.username}`} />;
  return null;
}

/** The admin area's or your settings' card in the top bar: what you are in, not a switcher;
 *  on a phone, its name is `short`, for it to fit. */
function AreaCard({ tile, name, short, title }: { tile: ReactNode; name: string; short: string; title: string }) {
  return (
    <div className="top-context area" title={title}>
      <span className="top-context-tile" aria-hidden="true">
        {tile}
      </span>
      <span className="top-context-name">
        <span className="long">{name}</span>
        <span className="short" aria-hidden="true">
          {short}
        </span>
      </span>
    </div>
  );
}

/** On a small screen, a project's sections also sit in a bar at the bottom: all of them up
 *  to this many, else the first ones and More for the rest. Their own pages are in the
 *  drawer (☰), which opens on the section's; so does the section's button, tapped again. */
const BAR_SIZE = 5;

/** Whether the page is in what an entry leads to: its own pattern, else its address. */
function isCurrent(item: Item, pathname: string) {
  return item.match ? item.match.test(pathname) : !!matchPath({ path: item.to, end: !!item.end }, pathname);
}

function BarLink({ item, onPages }: { item: Item; onPages: (item: Item) => void }) {
  const { pathname } = useLocation();
  const pf = usePrefetch(item.prefetch ?? null);
  const on = isCurrent(item, pathname);
  return (
    <Link
      to={item.to}
      {...pf}
      className={`bottom-bar-item${on ? " active" : ""}`}
      aria-current={on ? "page" : undefined}
      onClick={(e) => {
        // the section you are in, tapped again: its own pages, in the drawer
        if (!on || !hasSubMenu(item)) return;
        e.preventDefault();
        onPages(item);
      }}
    >
      {item.icon}
      <span className="bottom-bar-label">{item.label}</span>
    </Link>
  );
}

/** The bar at the bottom of a small screen (BAR_SIZE); hidden on a wide one (styles.css).
 *  More slides up a sheet with the other sections, under the bar, which stays: tapped again,
 *  More closes it, and so do the dimmed page, Escape, a page chosen and the drawer (☰). */
function BottomBar({ items, label, onPages, drawerOpen }: { items: Item[]; label: string; onPages: (item: Item) => void; drawerOpen: boolean }) {
  const { pathname } = useLocation();
  const [more, setMore] = useState(false);
  const moreBtn = useRef<HTMLButtonElement>(null);
  const sheet = useRef<HTMLDivElement>(null);
  useEffect(() => setMore(false), [pathname]);
  useEffect(() => {
    if (drawerOpen) setMore(false);
  }, [drawerOpen]);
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
  if (!items.length) return null;
  const fits = items.length <= BAR_SIZE;
  const shown = fits ? items : items.slice(0, BAR_SIZE - 1);
  const rest = items.slice(shown.length);
  return (
    <>
      {rest.length > 0 && (
        <>
          <div className={`more-scrim${more ? " open" : ""}`} onClick={() => setMore(false)} aria-hidden="true" />
          <div ref={sheet} id="more-sheet" className={`more-sheet${more ? " open" : ""}`} role="dialog" aria-label={`More in ${label}`} inert={!more}>
            <span className="more-sheet-grip" aria-hidden="true" />
            <h2 className="more-sheet-title">More in {label}</h2>
            <nav className="side-items" aria-label={`More in ${label}`}>
              {rest.map((it, i) => (
                <Fragment key={it.to + it.label}>
                  {/* the project's own management (Members, Settings) after a rule */}
                  {it.bottom && i > 0 && !rest[i - 1].bottom && <span className="more-sheet-rule" aria-hidden="true" />}
                  <SideLink item={it} collapsed={false} onNavigate={() => setMore(false)} />
                </Fragment>
              ))}
            </nav>
          </div>
        </>
      )}
      <nav className="bottom-bar" aria-label={label}>
        {shown.map((it) => (
          <BarLink key={it.to + it.label} item={it} onPages={onPages} />
        ))}
        {rest.length > 0 && (
          <button
            ref={moreBtn}
            type="button"
            // lit while the page is one of the sections it holds, or its sheet is open
            className={`bottom-bar-item${more || rest.some((it) => isCurrent(it, pathname)) ? " active" : ""}`}
            aria-expanded={more}
            aria-controls="more-sheet"
            onClick={() => setMore(!more)}
          >
            <Ellipsis size={16} aria-hidden />
            <span className="bottom-bar-label">More</span>
          </button>
        )}
      </nav>
    </>
  );
}

/** Where the page is in a project's menu: its section, and which of the section's own pages. */
function sectionOf(items: Item[], pathname: string): { section?: Item; tab?: Item } {
  const section = items.find((it) => isCurrent(it, pathname));
  return { section, tab: section?.children?.find((c) => isCurrent(c, pathname)) };
}

/** What an entry says under its name: only what matters there, a failure, something that
 *  waits, a risk, a date close by, work given to you or left in the web IDE; most entries
 *  say nothing. */
type SideNote = { text: string; tone?: "danger" | "warn" };

/** Days from today to a date (`YYYY-MM-DD`), in the reader's own days. */
function daysTo(d: string) {
  const [y, m, dd] = d.split("-").map(Number);
  const now = new Date();
  return Math.round((new Date(y, m - 1, dd).getTime() - new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime()) / 86_400_000);
}

/** Their notes are kept a minute: the menu asks on every page of the project. */
const NOTE_STALE_MS = 60_000;

/**
 * The notes of a project's pages, by the address of the entry that says it (`Item.to`).
 * Asked while the menu shows (`on`: a wide screen, or the drawer open), each only where
 * its page is in the menu, with the key its own page uses: one request between them. The
 * web IDE's work is said under Files, where Clone opens it, and read again on leaving it.
 */
/** How long the menu's notes wait for the slowest of them before showing those in. */
const NOTES_WAIT_MS = 1500;
/** How long, at most, notes all in wait for the browser to be idle before they show. */
const NOTES_IDLE_MS = 300;

function useSideNotes(p: S["ProjectDetail"] | null, ref: string, sections: Item[], on: boolean): Record<string, SideNote> {
  const { user } = useSession();
  const { pathname } = useLocation();
  const id = p?.id ?? 0;
  const main = p?.default_branch ?? "main";
  const web = p ? `/${p.full_path}` : "";
  const listed = (to: string) => sections.some((it) => it.to === to || it.children?.some((c) => c.to === to));
  const ask = (to: string) => on && !!p && listed(to);
  const filesTo = filesLink(web, ref);
  // merge requests waiting for your review here, as Home counts them
  const work = useWork(ask(`${web}/-/merge_requests`) && !!user);
  const schedules = useQuery({
    queryKey: ["schedules", id],
    queryFn: () => api.get<S["ScheduleDto"][]>(`/projects/${id}/pipeline_schedules`),
    enabled: ask(`${web}/-/pipeline_schedules`),
    staleTime: NOTE_STALE_MS,
  });
  // what the web IDE keeps of this ref in this browser, not committed yet
  const inIde = /\/-\/ide(\/|$)/.test(pathname);
  const drafts = useQuery({
    queryKey: ["ide-drafts", user?.id, id, ref, inIde],
    queryFn: () => loadDrafts({ userId: user!.id, projectId: id, ref }),
    enabled: ask(filesTo) && !!user && !!p?.can_write_repository,
  });
  const pipeline = useQuery({
    queryKey: ["pipelines", id, "latest", main],
    queryFn: () => api.get<S["PipelineSummary"][]>(`/projects/${id}/pipelines${qs({ ref: main, per_page: 1 })}`),
    enabled: ask(`${web}/-/pipelines`) && !!p?.can_read_code,
    staleTime: NOTE_STALE_MS,
  });
  const envs = useQuery({
    queryKey: ["environments", id, false],
    queryFn: () => api.get<S["EnvironmentRow"][]>(`/projects/${id}/environments?state=available`),
    enabled: ask(`${web}/-/environments`) && !!p?.can_read_code,
    staleTime: NOTE_STALE_MS,
  });
  const findings = useQuery({
    queryKey: ["security", id, "detected", "triage"],
    queryFn: () => api.get<S["SecurityOverview"]>(`/projects/${id}/security/findings${qs({ state: "detected", per_page: 100 })}`),
    enabled: ask(`${web}/-/security`),
    staleTime: NOTE_STALE_MS,
  });
  const milestones = useQuery({
    queryKey: ["milestones", id, "active"],
    queryFn: () => api.get<S["Milestone"][]>(`/projects/${id}/milestones${qs({ state: "active" })}`),
    enabled: ask(`${web}/-/milestones`),
    staleTime: NOTE_STALE_MS,
  });
  const mine = useQuery({
    queryKey: ["issues", id, "assigned", user?.id],
    queryFn: () => api.get<S["IssueList"]>(`/projects/${id}/issues${qs({ state: "opened", assignee_id: user!.id, per_page: 100 })}`),
    enabled: ask(`${web}/-/issues`) && !!user,
    staleTime: NOTE_STALE_MS,
  });
  // they come in together, once every one asked has answered (or after NOTES_WAIT_MS): one by
  // one, each pushed the entries under it down again
  const waiting = [work, schedules, drafts, pipeline, envs, findings, milestones, mine].some((q) => q.isLoading);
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
  if (pipeline.data?.[0]?.status === "failed") notes[`${web}/-/pipelines`] = { text: `${main} failed`, tone: "danger" };
  const prod = (envs.data ?? []).filter((e) => e.tier === "production");
  const broke = prod.find((e) => e.last_deployment?.status === "failed");
  const waits = prod.find((e) => e.last_deployment?.status === "blocked");
  if (broke) notes[`${web}/-/environments`] = { text: `${broke.name} failed`, tone: "danger" };
  else if (waits) notes[`${web}/-/environments`] = { text: `${waits.name} waits`, tone: "warn" };
  const c = findings.data?.counts;
  if (c && c.critical + c.high > 0) notes[`${web}/-/security`] = { text: [c.critical > 0 && `${c.critical} critical`, c.high > 0 && `${c.high} high`].filter(Boolean).join(" · ") };
  // the next milestone due: once it is two weeks away, or late
  const next = (milestones.data ?? []).filter((m) => m.due_date).sort((a, b) => a.due_date!.localeCompare(b.due_date!))[0];
  const days = next ? daysTo(next.due_date!) : Infinity;
  if (next && days < 0) notes[`${web}/-/milestones`] = { text: `${next.title} is late`, tone: "warn" };
  else if (next && days <= 14) notes[`${web}/-/milestones`] = { text: `${next.title} ${days === 0 ? "today" : days === 1 ? "tomorrow" : `in ${days} days`}` };
  const n = mine.data?.issues.length ?? 0;
  if (n > 0) notes[`${web}/-/issues`] = { text: `${n} assigned to you` };
  const review = (work.data?.review_requests ?? []).filter((m) => m.project_id === id && (!m.review_state || m.review_state === "unreviewed")).length;
  if (review > 0) notes[`${web}/-/merge_requests`] = { text: `${review} to review`, tone: "warn" };
  // a schedule still on, whose last run failed: nobody watches it run
  const broken = (schedules.data ?? []).filter((s) => s.active && s.last_pipeline?.[1] === "failed");
  if (broken.length) notes[`${web}/-/pipeline_schedules`] = { text: broken.length > 1 ? `${broken.length} failed` : `${broken[0].description} failed`, tone: "danger" };
  const files = drafts.data ? Object.keys(drafts.data.drafts).length : 0;
  if (files > 0) notes[filesTo] = { text: `${files} ${files === 1 ? "file" : "files"} not committed`, tone: "warn" };
  held.current = { id, notes };
  return notes;
}

/** A section's note in the project's menu: the most pressing of its pages' (a failure,
 *  then what waits, then the rest), the first one listed among equals. */
function sectionNote(section: Item, notes: Record<string, SideNote>): SideNote | undefined {
  const all = [section.to, ...(section.children ?? []).map((c) => c.to)].map((to) => notes[to]).filter((n): n is SideNote => !!n);
  const rank = (n: SideNote) => (n.tone === "danger" ? 0 : n.tone === "warn" ? 1 : 2);
  return all.sort((a, b) => rank(a) - rank(b))[0];
}

/** The menu entries the frame names a page by: a project's sections, a group's pages, the
 *  admin area's or your settings' pages. */
function frameItems(nav: Nav, area: Area | null): Item[] {
  if (nav.kind === "project") return projectItems(nav.project, nav.ref ?? nav.project.default_branch ?? "main");
  if (nav.kind === "group") return groupItems(nav.group);
  if (area === "admin") return areaItems("/admin", ADMIN_PAGES, ADMIN_ICONS);
  if (area === "settings") return areaItems("/profile", PROFILE_PAGES, PROFILE_ICONS);
  return [];
}

/** The page's names the menu shows beside it, for the page's own head (ListHead), which
 *  then leaves its title to assistive tech: the section's pages' heading and the page's entry
 *  in a sub-menu, else the page's entry. None while the menu shows no words: folded, or on a
 *  small screen, where it is a drawer. What the menu does on a page does not show a title in
 *  place, which would push the page down under the pointer: after Back the page keeps the
 *  names of the section's pages it left, and a fold counts from the next page. */
function useFrameNames(sub: SubMenu, folded: boolean, narrow: boolean): string[] {
  const { nav, area } = useShellView();
  const { pathname } = useLocation();
  const [fold, setFold] = useState({ pathname, folded });
  if (fold.pathname !== pathname) setFold({ pathname, folded });
  const words = !narrow && !(fold.pathname === pathname ? fold.folded : folded);
  let names: (string | undefined)[] = [];
  if (words) {
    const pages = sub.open ?? sub.closed;
    if (nav.kind === "project") names = pages ? [pages.label, pages.children?.find((c) => isCurrent(c, pathname))?.label] : [sub.route?.label];
    else names = [frameItems(nav, area).find((it) => isCurrent(it, pathname))?.label];
  }
  const key = names.filter(Boolean).join("\n");
  return useMemo(() => (key ? key.split("\n") : []), [key]);
}

/** Whether the sidebar is a drawer, opened by ☰ (styles.css: 900 px and less). */
function useNarrow() {
  const query = "(max-width: 900px)";
  const [narrow, setNarrow] = useState(() => matchMedia(query).matches);
  useEffect(() => {
    const m = matchMedia(query);
    const change = () => setNarrow(m.matches);
    m.addEventListener("change", change);
    return () => m.removeEventListener("change", change);
  }, []);
  return narrow;
}

function Sidebar({
  collapsed,
  setCollapsed,
  mobileOpen,
  closeMobile,
  openMobile,
  sub,
  narrow,
}: {
  collapsed: boolean;
  setCollapsed: (c: boolean) => void;
  mobileOpen: boolean;
  closeMobile: () => void;
  /** the drawer opens and stays open as the page changes once (a section chosen in it) */
  openMobile: (keep?: boolean) => void;
  sub: SubMenu;
  narrow: boolean;
}) {
  const { user } = useSession();
  const { pathname } = useLocation();
  // while a page loads, the sidebar keeps what it showed (its context and area)
  const { nav, area } = useShellView();
  const mrs = useQuery({
    // under ["mrs", id]: the merge request pages' invalidations refresh it
    // the same key as the merge request list's unfiltered count: one request
    queryKey: ["mrs", nav.kind === "project" ? nav.project.id : 0, "count", ""],
    queryFn: () => api.get<S["MrCount"]>(`/projects/${nav.kind === "project" ? nav.project.id : 0}/merge_requests_count`),
    enabled: nav.kind === "project" && nav.project.can_read_code,
    staleTime: 30_000,
  });
  const issues = useQuery({
    queryKey: ["issues", nav.kind === "project" ? nav.project.id : 0, "count"],
    queryFn: () => api.get<S["IssueList"]>(`/projects/${nav.kind === "project" ? nav.project.id : 0}/issues${qs({ per_page: 1 })}`),
    enabled: nav.kind === "project",
    staleTime: 30_000,
  });
  // the main menu: home, projects, the admin area, recent projects, organizations
  const global = nav.kind === "global" && !area;
  const lists = global;
  // opened on a project's or a group's address: no menu until its context comes
  const pending = nav.kind === "pending" && !area;
  const work = useWork(!!user && lists);
  const waiting = work.data ? work.data.todos_pending : undefined;
  const c = collapsed && !mobileOpen;
  useRememberProject(user?.id, nav.kind === "project" ? nav.project : null);
  const recent = useRecentProjects(user?.id);
  const mine = useMyProjects("", !!user && lists);
  // your organizations: the top-level groups you belong to, not every one you may see
  const groups = useMyGroups(!!user && lists);
  const orgs = groups.data ?? [];
  // the first menu comes in one piece: the main menu waits for its lists (the to-do
  // count, recent projects, organizations) rather than growing as each one answers,
  // MENU_WAIT_MS at most; later, a menu that slides in brings what it has
  const [opened, setOpened] = useState(false);
  const [waitedOut, setWaitedOut] = useState(false);
  const hold = global && !!user && !opened && !waitedOut && (work.isLoading || mine.isLoading || groups.isLoading);
  useEffect(() => {
    if (!hold) return;
    const t = setTimeout(() => setWaitedOut(true), MENU_WAIT_MS);
    return () => clearTimeout(t);
  }, [hold]);
  if (!opened && !hold && !pending) setOpened(true);
  const recents = global && user && !hold ? recentItems(recent, mine.data) : [];

  // back one level: to the group the project or subgroup is in, else home; a personal
  // project's namespace is its owner's page, not a menu (home then)
  const top = nav.kind === "project" && nav.project.ancestors.length === 1 ? nav.project.ancestors[0] : undefined;
  const topKind = useQuery({
    queryKey: keys.pathResolve(top?.full_path ?? ""),
    queryFn: () => fetchers.pathResolve(top!.full_path),
    enabled: !!top && top.full_path !== user?.username,
    staleTime: 300_000,
  });
  const personal = !!top && (top.full_path === user?.username || topKind.data?.kind === "user");
  const parent = nav.kind === "project" ? nav.project.ancestors.at(-1) : nav.kind === "group" ? nav.group.ancestors.at(-1) : undefined;
  const up = parent && !personal ? parent : undefined;
  const back = global || pending ? null : up ? { to: `/${up.full_path}`, label: up.name, title: `Back to ${up.name}` } : { to: "/", label: "Home", title: "Back to Home" };
  const open = nav.kind === "project" ? sub.open : null;
  // back to home: its page and the main menu's lists, so the menu slides in whole
  const backPf = usePrefetch(up ? { kind: "group", id: up.id, path: up.full_path } : back ? { kind: "home" } : null);

  // the level shown, and how the menu came in when it changed (derived while rendering)
  const level = levelOf(nav, area, open?.label);
  const [shown, setShown] = useState(() => ({ ...level, since: Date.now(), enter: "" }));
  if (shown.key !== level.key) {
    const settled = Date.now() - shown.since > SETTLED_MS;
    // within a project, its depth; between two (another project), the depth of each
    const same = shown.scope === level.scope;
    const from = same ? shown.depth : shown.base;
    const to = same ? level.depth : level.base;
    // the first menu of a page opened from its address just shows: nothing was left
    const enter = !settled || shown.key === "pending" ? "" : to > from ? "in-deeper" : to < from ? "in-back" : "in-across";
    setShown({ ...level, since: Date.now(), enter });
  }
  // a level the menu itself went to (a section chosen, Back) takes the focus with it: the
  // entry that had it is gone
  const aside = useRef<HTMLElement>(null);
  const focusIn = useRef(false);
  useEffect(() => {
    if (!focusIn.current) return;
    focusIn.current = false;
    const level = aside.current?.querySelector(".side-level");
    (level?.querySelector<HTMLElement>(".side-items .side-link.active") ?? level?.querySelector<HTMLElement>(".side-items .side-link"))?.focus();
  }, [shown.key]);

  let items: Item[];
  const ref = nav.kind === "project" ? (nav.ref ?? nav.project.default_branch ?? "main") : "main";
  const sections = nav.kind === "project" ? projectItems(nav.project, ref, mrs.data?.opened, issues.data?.opened) : [];
  // asked while the menu shows: on a small screen, once the drawer opens
  const notes = useSideNotes(nav.kind === "project" ? nav.project : null, ref, sections, !narrow || mobileOpen);
  // what you are in is named by the card in the top bar (TopContext); a section's pages
  // under its name
  if (nav.kind === "project" && open) {
    items = (sections.find((it) => it.label === open.label)?.children ?? []).map((c) => ({ ...c, group: open.label }));
  } else if (nav.kind === "project") {
    items = sections;
  } else if (nav.kind === "group") {
    items = groupItems(nav.group);
  } else if (area === "admin") {
    items = areaItems("/admin", ADMIN_PAGES, ADMIN_ICONS);
  } else if (area === "settings" && user) {
    items = areaItems("/profile", PROFILE_PAGES, PROFILE_ICONS);
  } else if (pending || hold) {
    items = [];
  } else if (!user) {
    // signed out: what is public
    items = [{ to: "/explore", label: "Explore", icon: <Compass size={16} /> }];
  } else {
    items = [
      { to: "/", label: "Home", icon: <Home size={16} />, end: true, count: waiting },
      // your projects, your organizations and what others share (Explore): one page, three tabs
      { to: "/dashboard/projects", label: "Projects", icon: <FolderGit2 size={16} />, match: /^\/(dashboard\/(projects|groups)|explore)\/?$/ },
      ...(user.is_admin ? [{ to: "/admin", label: "Admin area", icon: <Shield size={16} />, match: /^\/admin(\/|$)/ }] : []),
    ];
  }
  // the project's own management (Members, Settings) at the bottom of its menu
  const low = nav.kind === "project" && !open ? items.filter((it) => it.bottom) : [];
  const high = low.length ? items.filter((it) => !it.bottom) : items;

  const link = (it: Item) => {
    // a section with pages of its own: its first one, and its pages in the menu
    const deeper = nav.kind === "project" && !open && hasSubMenu(it);
    const choose = (e: React.MouseEvent) => {
      // opened in another tab (a modified click): this one's menu stays
      if (e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
      focusIn.current = true;
      // with the navigation (a transition): the menu changes as the next page shows,
      // not while the page being left still does
      startTransition(() => {
        sub.openSub(it.label);
      });
      // the drawer stays open on its pages
      if (mobileOpen) openMobile(it.to !== pathname);
    };
    const note = nav.kind !== "project" ? undefined : open ? notes[it.to] : sectionNote(it, notes);
    return <SideLink key={it.to + it.label} item={it} collapsed={c} onNavigate={deeper ? choose : closeMobile} note={note} />;
  };
  const backLink =
    nav.kind === "project" && open ? (
      // back to the project's menu: the page stays, and so does the drawer
      <button
        type="button"
        className="side-link back"
        onClick={() => {
          focusIn.current = true;
          sub.back();
        }}
        title={`Back to ${nav.project.name}'s menu`}
        aria-label={`Back to ${nav.project.name}'s menu`}
      >
        <ChevronLeft size={16} />
        <span className="side-label grow">{nav.project.name}</span>
      </button>
    ) : (
      back && (
        <Link to={back.to} className="side-link back" {...backPf} onClick={closeMobile} title={back.title} aria-label={back.title}>
          <ChevronLeft size={16} />
          <span className="side-label grow">{back.label}</span>
        </Link>
      )
    );

  return (
    <>
      {/* folded, its icons' tips show beside the rail rather than over the page */}
      <aside ref={aside} className={`sidebar ${c ? "collapsed" : ""} ${mobileOpen ? "open" : ""}`} aria-label="Navigation" data-tip-side={c ? "right" : undefined}>
        {/* one level of the menu: a new one comes in sliding (levelOf) */}
        <div key={level.key} className={`side-level${shown.key === level.key && shown.enter ? ` ${shown.enter}` : ""}`}>
          {backLink}
          <nav className="side-items">
            {/* the entries in runs under their heading (a section's pages, the admin area's), as they come */}
            {high
              .reduce<{ label?: string; items: Item[] }[]>((runs, it) => {
                const last = runs.at(-1);
                if (last && last.label === it.group) last.items.push(it);
                else runs.push({ label: it.group, items: [it] });
                return runs;
              }, [])
              .map((run) =>
                run.label ? (
                  <SideGroup key={run.label} label={run.label}>
                    {run.items.map(link)}
                  </SideGroup>
                ) : (
                  run.items.map(link)
                ),
              )}
            {recents.length > 0 && (
              <SideGroup label="Recent">
                {recents.map((it) => (
                  <SideLink key={it.to} item={it} collapsed={c} onNavigate={closeMobile} />
                ))}
              </SideGroup>
            )}
            {global && user && !hold && orgs.length > 0 && (
              <SideGroup label="Organizations">
                {orgs.slice(0, SIDE_GROUP_MAX).map((g) => (
                  <SideLink key={g.id} item={{ to: `/${g.full_path}`, label: g.name, title: g.full_path, icon: <Tile name={g.name} src={g.avatar_url} group />, end: true }} collapsed={c} onNavigate={closeMobile} />
                ))}
                {orgs.length > SIDE_GROUP_MAX && (
                  <SideLink item={{ to: "/dashboard/groups", label: `All ${orgs.length} organizations`, icon: <Ellipsis size={16} />, match: /(?!)/ }} collapsed={c} onNavigate={closeMobile} />
                )}
              </SideGroup>
            )}
            {/* over Collapse; on a short window, after the others */}
            {low.length > 0 && (
              <>
                <span className="side-push" aria-hidden="true" />
                <div className="side-bottom">{low.map(link)}</div>
              </>
            )}
          </nav>
        </div>
        <CollapseButton collapsed={collapsed} setCollapsed={setCollapsed} />
        <div inert={c}>
          <SideVersion />
        </div>
      </aside>
      {nav.kind === "project" && (
        <BottomBar
          // the sections; the project's Overview is in ☰
          items={sections.filter((it) => !it.home)}
          label={nav.project.name}
          drawerOpen={mobileOpen}
          onPages={(it) => {
            sub.openSub(it.label);
            openMobile();
          }}
        />
      )}
    </>
  );
}

function CollapseButton({ collapsed, setCollapsed }: { collapsed: boolean; setCollapsed: (c: boolean) => void }) {
  return (
    <button className="side-link collapse-btn" onClick={() => setCollapsed(!collapsed)} title={collapsed ? "Expand sidebar" : "Collapse sidebar"} aria-label={collapsed ? "Expand sidebar" : "Collapse sidebar"}>
      {collapsed ? <ChevronsRight size={16} /> : <ChevronsLeft size={16} />}
      <span className="side-label">Collapse</span>
    </button>
  );
}

/** Where the page is, past the project or group the top bar's card names (TopContext), and
 *  past its section and its entry in the section's pages: a page the menu lists needs no crumb. */
function Breadcrumbs() {
  const nav = useNav();
  const { pathname } = useLocation();
  let items = nav.kind === "project" || nav.kind === "group" ? (nav.crumbs ?? []) : [];
  if (nav.kind === "project" && items.length) {
    const { section, tab } = sectionOf(projectItems(nav.project, nav.ref ?? nav.project.default_branch ?? "main"), pathname);
    if (section && items.every((c) => c.label === section.label || c.label === tab?.label)) items = [];
  } else if (nav.kind === "group" && items.length) {
    const entry = groupItems(nav.group).find((it) => isCurrent(it, pathname));
    if (entry && items.every((c) => c.label === entry.label)) items = [];
  }
  if (items.length === 0) return <div className="grow" />;
  return (
    <nav className="breadcrumbs grow" aria-label="Breadcrumb">
      {items.map((c, i) => (
        <span key={i} className="crumb">
          {i > 0 && <span className="sep">/</span>}
          {c.to && i < items.length - 1 ? <Link to={c.to}>{c.label}</Link> : <span className={i === items.length - 1 ? "current" : ""}>{c.label}</span>}
        </span>
      ))}
    </nav>
  );
}

export function ThemeButton() {
  const { theme, setTheme } = useTheme();
  // the icon a change brings turns in (styles.css); the one shown on load just shows
  const [changed, setChanged] = useState(false);
  const next = theme === "system" ? "light" : theme === "light" ? "dark" : "system";
  const cls = changed ? "theme-icon" : undefined;
  const icon = theme === "light" ? <Sun size={16} className={cls} /> : theme === "dark" ? <Moon size={16} className={cls} /> : <Monitor size={16} className={cls} />;
  return (
    <button
      className="icon-btn"
      onClick={() => {
        setChanged(true);
        setTheme(next);
      }}
      title={`Theme: ${theme} (click for ${next})`}
      aria-label={`Theme: ${theme}`}
    >
      {icon}
    </button>
  );
}

/** A menu of the top bar, under its button, its right edges lined up: the keyboard moves
 *  through it, Escape closes it and gives the focus back to its button. */
function TopbarMenu({ trigger, children }: { trigger: ReactElement; children: ReactNode }) {
  return (
    <BMenu.Root modal={false}>
      <BMenu.Trigger render={trigger} />
      <BMenu.Portal>
        <BMenu.Positioner className="positioner" side="bottom" align="end" sideOffset={6}>
          <BMenu.Popup className="dropdown topbar-menu">{children}</BMenu.Popup>
        </BMenu.Positioner>
      </BMenu.Portal>
    </BMenu.Root>
  );
}

/** An entry of such a menu that goes to a page. */
function MenuLink({ to, children }: { to: string; children: ReactNode }) {
  return (
    <BMenu.LinkItem className="dropdown-item" closeOnClick render={<Link to={to} />}>
      {children}
    </BMenu.LinkItem>
  );
}

function UserMenu() {
  const { user, logout } = useSession();
  if (!user) return null;
  return (
    <TopbarMenu
      trigger={
        <button className="avatar-btn" title={user.username}>
          <Avatar name={user.name || user.username} src={user.avatar_url} />
        </button>
      }
    >
      {/* who is signed in; "Your profile" below goes to their page */}
      <div className="menu-head">
        <strong className="ellipsis">{user.name || user.username}</strong>
        <span className="faint small ellipsis">@{user.username}</span>
      </div>
      <MenuLink to={`/${user.username}`}>
        <User size={15} /> Your profile
      </MenuLink>
      <MenuLink to="/profile">
        <Settings size={15} /> Settings
      </MenuLink>
      <MenuLink to="/profile/keys">
        <KeyRound size={15} /> SSH keys
      </MenuLink>
      <BMenu.Separator className="dropdown-sep" />
      <BMenu.Item className="dropdown-item" onClick={() => logout()}>
        <LogOut size={15} /> Sign out
      </BMenu.Item>
    </TopbarMenu>
  );
}

/** While the account's address is unconfirmed: notifications wait for it. */
/** An administrator signed in as someone else: who, and a way back. */
function ImpersonationBanner() {
  const { user, impersonator } = useSession();
  const toast = useToast();
  if (!user || !impersonator) return null;
  return (
    <div className="banner impersonation-banner" role="status">
      <UserCheck size={16} />
      <span className="grow">
        You are signed in as <strong>{user.name || user.username}</strong> (@{user.username}) by impersonation, as {impersonator.username}. Everything you do is audited as
        yours; keys, tokens and account settings are off limits.
      </span>
      <button
        className="btn small"
        onClick={async () => {
          try {
            await api.post("/auth/stop_impersonating");
            window.location.assign("/admin/users");
          } catch (e) {
            toast.error(e);
          }
        }}
      >
        Stop impersonating
      </button>
    </div>
  );
}

/** The administrator's message for everyone (Admin > Settings); dismissed until it changes. */
function SiteBanner() {
  const q = useQuery({ queryKey: ["banner"], queryFn: () => api.get<S["Banner"] | null>("/banner"), staleTime: 60_000 });
  const b = q.data;
  const key = b ? `banner.dismissed:${b.text}` : "";
  const [hidden, setHidden] = useState(false);
  let dismissed = false;
  try {
    dismissed = !!key && localStorage.getItem(key) === "1";
  } catch {
    // storage blocked: the banner just stays
  }
  if (!b || hidden || dismissed) return null;
  return (
    <div className={`banner site-banner ${b.tone}`} role="status">
      {b.tone === "warn" ? <AlertTriangle size={16} /> : <Info size={16} />}
      <span className="grow">{b.text}</span>
      <button
        className="icon-btn"
        aria-label="Dismiss"
        title="Dismiss"
        onClick={() => {
          try {
            localStorage.setItem(key, "1");
          } catch {
            // not remembered: hidden for this page only
          }
          setHidden(true);
        }}
      >
        <X size={15} />
      </button>
    </div>
  );
}

/** This server's version and the latest release, for administrators (Admin > Settings turns the check off). */
function useUpdateStatus() {
  const { user } = useSession();
  const q = useQuery({
    queryKey: ["admin-update"],
    queryFn: () => api.get<S["UpdateStatus"]>("/admin/update"),
    enabled: !!user?.is_admin,
    staleTime: 3_600_000,
  });
  return user?.is_admin ? q.data : undefined;
}

/** For administrators: a newer Forgust release is out, in a notice that stays until dismissed (then until the next one). */
function UpdateNotice() {
  const status = useUpdateStatus();
  const { announce, withdraw } = useToast();
  const v = status?.available;
  const url = status?.url;
  useEffect(() => {
    if (!v) return;
    // remembered per release, as the site banner is per text: a notice left
    // open in another tab, for an older release, cannot bring this one back
    const seen = `forgust.update.dismissed:${v}`;
    try {
      if (localStorage.getItem(seen) === "1") return;
    } catch {
      // storage blocked: shown on each load
    }
    const key = `update:${v}`;
    announce({
      key,
      title: "Update available",
      text: `Forgust ${v} is available.`,
      action: url ? { label: "View release notes", href: url } : undefined,
      onDismiss: () => {
        try {
          localStorage.setItem(seen, "1");
        } catch {
          // not remembered: back on the next load
        }
      },
    });
    // gone with what it says: signed out, the check turned off, a newer release
    return () => withdraw(key);
  }, [v, url, announce, withdraw]);
  return null;
}

/** The bottom of the sidebar, for administrators: this server's version, and a newer one. */
function SideVersion() {
  const status = useUpdateStatus();
  if (!status) return null;
  const title = `Forgust ${status.available} is available`;
  return (
    <div className="side-version">
      <span>v{status.current}</span>
      {status.available &&
        (status.url ? (
          <a href={status.url} target="_blank" rel="noreferrer" title={title}>
            <span className="dot" />
            Update available
          </a>
        ) : (
          <span title={title}>Update available</span>
        ))}
    </div>
  );
}

function EmailBanner() {
  const { user, emailEnabled } = useSession();
  // no email here: no link was sent, and none can be
  if (!user || user.email_verified !== false || !emailEnabled) return null;
  return (
    <div className="banner email-banner" role="status">
      <span className="grow">
        Confirm <strong>{user.email}</strong>: open the link we sent. Until then you get no notifications by email.
      </span>
      <ResendLink />
    </div>
  );
}

function NewMenu() {
  const nav = useNav();
  const items = newItems(nav);
  const here = items.filter((i) => i.here);
  return (
    <TopbarMenu
      trigger={
        <button className="icon-btn" title="Create new…" aria-label="Create new">
          <Plus size={18} />
        </button>
      }
    >
      {/* what goes in this project or group, then what goes anywhere */}
      {here.map((i) => (
        <MenuLink key={i.to} to={i.to}>
          {i.label}
        </MenuLink>
      ))}
      {here.length > 0 && <BMenu.Separator className="dropdown-sep" />}
      {items
        .filter((i) => !i.here)
        .map((i) => (
          <MenuLink key={i.to} to={i.to}>
            {i.label}
          </MenuLink>
        ))}
    </TopbarMenu>
  );
}


/** The app frame: sidebar, slim top bar with breadcrumbs, and the page. */
/** Pages a signed-out visitor reaches to get in: they replace the top bar with their own frame. */
const AUTH_PATHS = ["/login", "/setup", "/forgot-password", "/reset-password", "/verify-email"];

/** The id of the page's slide as the sidebar folds or unfolds, among its other animations. */
const SLIDE = "sidebar-slide";

export function Shell({ children }: { children: ReactNode }) {
  const { user } = useSession();
  const [collapsed, setCollapsedPref] = usePref("sidebar.collapsed", false);
  const [mobileOpen, setMobileOpen] = useState(false);
  const loc = useLocation();
  useSettleNav();
  // the drawer closes as the page changes, but once after a section chosen in it: it shows
  // that section's pages
  const keepDrawer = useRef(false);
  useEffect(() => {
    if (keepDrawer.current) keepDrawer.current = false;
    else setMobileOpen(false);
  }, [loc.pathname]);
  const openMobile = (keep = false) => {
    keepDrawer.current = keep;
    setMobileOpen(true);
  };
  const closeMobile = () => {
    keepDrawer.current = false;
    setMobileOpen(false);
  };
  const { nav: shownNav } = useShellView();
  const sub = useSubMenu(shownNav);
  const narrow = useNarrow();
  const names = useFrameNames(sub, collapsed, narrow);
  // the page slides along as the sidebar folds or unfolds (FLIP: its margin changes at
  // once, a transform eases each part of it over from where it was); the sidebar itself
  // is clipped. Each part on its own: the page is centred in what the sidebar leaves, so
  // it moves by less than the margin does (half, on a wide screen), a banner by as much;
  // eased over by the margin's change, the page jumped by the difference first
  const mainRef = useRef<HTMLElement>(null);
  const before = useRef<Map<Element, number> | null>(null);
  const setCollapsed = (c: boolean) => {
    // where the parts are on screen now, partway through a slide included
    const el = mainRef.current;
    before.current = el ? new Map(Array.from(el.children, (part) => [part, part.getBoundingClientRect().left])) : null;
    setCollapsedPref(c);
  };
  useLayoutEffect(() => {
    const was = before.current;
    before.current = null;
    const el = mainRef.current;
    if (!was || !el) return;
    // the sidebar's own curve and duration (styles.css)
    const easing = getComputedStyle(el).getPropertyValue("--ease-in-out").trim() || "ease-in-out";
    const still = matchMedia("(prefers-reduced-motion: reduce)").matches;
    for (const part of Array.from(el.children)) {
      part.getAnimations().forEach((a) => a.id === SLIDE && a.cancel());
      const from = was.get(part);
      const dx = from == null ? 0 : from - part.getBoundingClientRect().left;
      if (still || Math.abs(dx) < 1) continue;
      part.animate([{ transform: `translateX(${dx}px)` }, { transform: "none" }], { id: SLIDE, duration: 240, easing });
    }
  }, [collapsed]);
  // Escape closes the menu on small screens
  useEffect(() => {
    if (!mobileOpen) return;
    const key = (e: KeyboardEvent) => e.key === "Escape" && setMobileOpen(false);
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  }, [mobileOpen]);

  // the sign-in pages are full screen: they bring their own frame (AuthLayout)
  if (!user && AUTH_PATHS.includes(loc.pathname)) {
    return (
      <main className="main-solo">
        <SiteBanner />
        {children}
      </main>
    );
  }
  // signed out, the same frame: what is public (Explore, a public project's sections and pages)
  return (
    <div className={`app ${collapsed ? "side-collapsed" : ""}`}>
      <header className="topbar">
        <button className="icon-btn mobile-only" onClick={() => setMobileOpen(!mobileOpen)} aria-label="Open navigation">
          <Menu size={18} />
        </button>
        <Link to="/" className="brand">
          <Logo size={24} />
          <span className="brand-name">Forgust</span>
        </Link>
        <TopContext onNavigate={() => setMobileOpen(false)} />
        <Breadcrumbs />
        {user ? (
          <>
            <button className="search-btn" onClick={() => openPalette()} aria-label={`Search or go to (${MOD}+K)`}>
              <Search size={15} />
              <span className="search-label">Search or go to…</span>
              <kbd>{IS_MAC ? "⌘K" : "Ctrl K"}</kbd>
            </button>
            <NewMenu />
            <InboxBell />
            <ThemeButton />
            <UserMenu />
          </>
        ) : (
          <>
            <ThemeButton />
            <Link to="/login" className="btn small">
              Sign in
            </Link>
          </>
        )}
      </header>
      {mobileOpen && <div className="scrim" onClick={() => setMobileOpen(false)} />}
      <Sidebar collapsed={collapsed} setCollapsed={setCollapsed} mobileOpen={mobileOpen} closeMobile={closeMobile} openMobile={openMobile} sub={sub} narrow={narrow} />
      <main className="main" ref={mainRef}>
        <ImpersonationBanner />
        <UpdateNotice />
        <SiteBanner />
        <EmailBanner />
        <FrameNames.Provider value={names}>{children}</FrameNames.Provider>
      </main>
      <HoverCards />
    </div>
  );
}

/**
 * The shell's frame while the app learns who is signed in (main.tsx): the top bar and,
 * if someone was signed in here last time, the sidebar, each where the shell puts it, so
 * nothing moves when the page comes; a slow answer shows the loader where the page goes.
 */
export function ShellFrame() {
  const [collapsed, setCollapsed] = usePref("sidebar.collapsed", false);
  const loc = useLocation();
  if (!wasSignedIn()) {
    // the sign-in pages bring their own frame
    if (AUTH_PATHS.includes(loc.pathname)) {
      // no top bar here to run a line under
      return (
        <main className="main-solo">
          <Spinner />
        </main>
      );
    }
    return (
      <>
        <header className="topbar">
          <Link to="/" className="brand">
            <Logo size={24} />
            Forgust
          </Link>
          <div className="grow" />
          <ThemeButton />
          <Link to="/login" className="btn small">
            Sign in
          </Link>
        </header>
        <main className="main-solo">
          <Spinner page />
        </main>
      </>
    );
  }
  return (
    <div className={`app ${collapsed ? "side-collapsed" : ""}`}>
      <header className="topbar">
        {/* in place for the brand's sake on small screens; the menu has nothing yet */}
        <button className="icon-btn mobile-only" aria-label="Open navigation">
          <Menu size={18} />
        </button>
        <Link to="/" className="brand">
          <Logo size={24} />
          <span className="brand-name">Forgust</span>
        </Link>
      </header>
      <aside className={`sidebar ${collapsed ? "collapsed" : ""}`} aria-label="Navigation">
        <div className="spacer" />
        <CollapseButton collapsed={collapsed} setCollapsed={setCollapsed} />
      </aside>
      <main className="main">
        <Spinner page />
      </main>
    </div>
  );
}
