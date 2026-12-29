import { Fragment, memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactElement, type ReactNode, type Ref } from "react";
import { Menu as BMenu } from "@base-ui/react/menu";
import { Link, matchPath, useLocation } from "react-router-dom";
import { Trans, useTranslation } from "react-i18next";
import { useMissed, useQuery } from "../api/query";
import {
  AlertTriangle,
  Check,
  UserCheck,
  Info,
  X,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  ChevronsLeft,
  ChevronsRight,
  ChevronsUpDown,
  Compass,
  Ellipsis,
  FolderGit2,
  Home,
  KeyRound,
  Languages,
  LogOut,
  Mail,
  Menu,
  Monitor,
  Moon,
  Plus,
  Search,
  Settings,
  Shield,
  Sun,
  SunMoon,
  User,
} from "lucide-react";
import { api, filesLink, qs, type S } from "../api/client";
import { closable, daysUntil, nextDue } from "../dates";
import { useSession, wasSignedIn } from "../session";
import { useToast } from "./toast";
import { usePref, useTheme } from "./theme";
import { LANGUAGES, setLanguage, type Language } from "../i18n";
import { openPalette } from "./palette";
import { useNav, useSettleNav, useSideView, type Area, type Nav } from "./nav";
import { useHeading } from "./heading";
import { HoverCards } from "../components/HoverCards";
import { Menu as DropMenu, type MenuItem } from "../components/controls";
import { Avatar, FrameNames, Spinner, Tile } from "../components/ui";
import { ResendLink } from "../components/ResendLink";
import { Logo } from "../components/Logo";
import { attentionQuery, fetchers, keys, useMyGroups, useMyProjects, usePrefetch, useStarred, useWork, type PrefetchTarget } from "../prefetch";
import { useRecentProjects, useRememberProject, type RecentProject } from "./recent";
import { adminItems, groupItems, hasSubMenu, nameOf, newItems, profileItems, projectItems, type Item } from "./navItems";
import { useMedia, useNarrow } from "./media";
import { useUserEvents } from "./live";
import { IS_MAC, MOD } from "./platform";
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
function SideLink(entry: SideEntryProps) {
  // a click draws again the two entries it changes, not the whole menu
  return <SideEntry {...entry} on={isCurrent(entry.item, useHeading())} />;
}
type SideEntryProps = { item: Item; collapsed: boolean; onNavigate: (e: React.MouseEvent) => void; note?: SideNote };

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

/** A titled run of entries under the main ones (recent projects, organizations);
 *  folded, its title becomes a short rule above its tiles. */
function SideGroup({ label, children, ruled, action }: { label: string; children?: ReactNode; ruled?: boolean; action?: ReactNode }) {
  return (
    <div className={ruled ? "side-group ruled" : "side-group"} role="group" aria-label={label}>
      <div className="side-heading" aria-hidden="true">
        <span className="side-label">{label}</span>
      </div>
      {action}
      {children}
    </div>
  );
}

/** The "+" of a group one adds to, at the end of its heading (which assistive tech does not read: it
 *  says what it does). Out of reach while the menu is folded, out of sight. */
function AddTo({ label, items, hidden }: { label: string; items: MenuItem[]; hidden: boolean }) {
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

/** Entries named alike (two "Marketplace" in other groups): each says its group too. */
function sayOwners(items: Item[]): Item[] {
  const named = new Map<string, number>();
  for (const it of items) named.set(it.label.toLowerCase(), (named.get(it.label.toLowerCase()) ?? 0) + 1);
  return items.map((it) => ((named.get(it.label.toLowerCase()) ?? 0) > 1 && it.title?.includes("/") ? { ...it, owner: it.title.slice(0, it.title.lastIndexOf("/")) } : it));
}

/** A name, and the group it is in where another entry has the same name. */
const Named = ({ item }: { item: Pick<Item, "label" | "owner"> }) => (
  <>
    {item.label}
    {item.owner && <span className="item-owner">{item.owner}</span>}
  </>
);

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
  if (nav.kind === "group") {
    // its settings' pages, one deeper, as a project's section's
    const base = 1 + nav.group.ancestors.length;
    const scope = `group-${nav.group.id}`;
    return { key: sub ? `${scope}-${sub}` : scope, depth: sub ? base + 1 : base, scope, base };
  }
  if (area) return at(area, 1);
  if (nav.kind === "pending") return at("pending", 0);
  return at("global", 0);
}

/**
 * Which section's own pages the sidebar shows (a sub-menu), in a project, or in a group (its
 * settings' pages, the same way). It is kept, not
 * read from the address: a project's home is also Code's Files page, and it shows the
 * project's menu when the project is opened, Code's once Code is chosen. So:
 * - choosing a section with pages of its own (`openSub`) opens its first one and its menu;
 * - Back goes to the project's Overview, which shows the project's menu;
 * - any other way to a page (a link, the palette, Back in the browser) keeps the menu while
 *   the page is in its section, and else opens the section's own, but on the project's home.
 * It changes only on a page of the project the frame shows: on the way to another one (its
 * context still loading), it stays.
 */
function useSubMenu(nav: Nav) {
  const { i18n } = useTranslation();
  const { pathname } = useLocation();
  const p = nav.kind === "project" ? nav.project : null;
  const g = nav.kind === "group" ? nav.group : null;
  const ref = nav.kind === "project" ? (nav.ref ?? nav.project.default_branch ?? "main") : "main";
  const items = useMemo(() => (p ? projectItems(p, ref) : g ? groupItems(g) : []), [p, g, ref, i18n.language]);
  const owner = p ? `project-${p.id}` : g ? `group-${g.id}` : "";
  const web = p ? `/${p.full_path}` : g ? `/${g.full_path}` : "";
  // a group's own pages are under its `-/`: the rest of its address is its projects' and subgroups'
  const inside = !!owner && (pathname === web || pathname.startsWith(p ? `${web}/` : `${web}/-/`));
  const route = inside ? items.find((it) => isCurrent(it, pathname)) : undefined;
  const key = `${owner}:${pathname}`;
  const [st, setSt] = useState<{ key: string; owner: string; open: string | null }>({ key: "", owner: "", open: null });
  if (owner && inside && st.key !== key) {
    // the project's own address is its Overview, which has no pages of its own: the project's menu
    const keep = st.owner === owner && st.open != null && !!route && nameOf(route) === st.open;
    setSt({ key, owner, open: keep ? st.open : route && hasSubMenu(route) ? nameOf(route) : null });
  }
  const find = (name: string | null) => (owner && st.owner === owner && name ? (items.find((it) => nameOf(it) === name && hasSubMenu(it)) ?? null) : null);
  return {
    route,
    open: find(st.open),
    /** `name`: the section's (nameOf) */
    openSub: (name: string) => {
      if (owner) setSt({ key, owner, open: name });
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
function SwitchLink({ to, icon, label, owner, title, prefetch, onNavigate }: { to: string; icon: ReactNode; label: string; owner?: string; title?: string; prefetch?: PrefetchTarget; onNavigate: () => void }) {
  const pf = usePrefetch(prefetch ?? null, to);
  return (
    <BMenu.LinkItem className="dropdown-item" closeOnClick render={<Link to={to} />} title={title} {...pf} onClick={onNavigate}>
      {icon}
      <span className="ellipsis">
        <Named item={{ label, owner }} />
      </span>
    </BMenu.LinkItem>
  );
}

/**
 * The card of the project or group you are in, at the top left of the top bar: its tile,
 * the groups it sits in and its name. It opens a menu to go elsewhere without going back
 * first: home, the groups above it, the projects you starred, your recent projects (this one
 * left out of both). The search is the top bar's own, beside it.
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
  const { t } = useTranslation("nav");
  const { user } = useSession();
  const [open, setOpen] = useState(false);
  const recent = useRecentProjects(user?.id);
  // your latest active projects fill the list up: asked for once it opens
  const mine = useMyProjects("", !!user && open);
  // the ones you starred come first, each project in one list only: known before it opens,
  // so that none moves from one list to the other under the pointer
  const stars = useStarred(!!user);
  const starredOnes = (stars.data ?? []).filter((p) => p.id !== projectId && !p.archived).slice(0, SIDE_GROUP_MAX);
  const recentOnes = recentItems(
    recent.filter((r) => r.id !== projectId),
    mine.data?.filter((p) => p.id !== projectId),
    starredOnes.map((p) => p.id),
  );
  // two of the same name, in either list, each say their group
  const both = sayOwners([...starredOnes.map(projectItem), ...recentOnes]);
  const starred = both.slice(0, starredOnes.length);
  const recents = both.slice(starredOnes.length);
  return (
    <BMenu.Root modal={false} open={open} onOpenChange={setOpen}>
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
          <BMenu.Popup className="dropdown switcher-menu">
            <SwitchLink to="/" icon={<Home size={15} />} label={t("menu.home")} onNavigate={onNavigate} />
            {/* the groups it sits in, from the top: the breadcrumbs start after the card */}
            {ancestors.map((a) => (
              <SwitchLink key={a.id} to={`/${a.full_path}`} icon={<Tile name={a.name} group />} label={a.name} title={a.full_path} onNavigate={onNavigate} />
            ))}
            {starred.length > 0 && (
              <>
                <BMenu.Separator className="dropdown-sep" />
                <BMenu.Group>
                  <BMenu.GroupLabel className="select-label">{t("lists.starred")}</BMenu.GroupLabel>
                  {starred.map((it) => (
                    <SwitchLink key={it.to} to={it.to} icon={it.icon} label={it.label} owner={it.owner} title={it.title} prefetch={it.prefetch} onNavigate={onNavigate} />
                  ))}
                </BMenu.Group>
              </>
            )}
            {recents.length > 0 && (
              <>
                <BMenu.Separator className="dropdown-sep" />
                <BMenu.Group>
                  <BMenu.GroupLabel className="select-label">{t("lists.recent_projects")}</BMenu.GroupLabel>
                  {recents.map((it) => (
                    <SwitchLink key={it.to} to={it.to} icon={it.icon} label={it.label} owner={it.owner} title={it.title} prefetch={it.prefetch} onNavigate={onNavigate} />
                  ))}
                </BMenu.Group>
              </>
            )}
          </BMenu.Popup>
        </BMenu.Positioner>
      </BMenu.Portal>
    </BMenu.Root>
  );
}

/** The top bar's card (ContextSwitcher) for the project or group the page is in, kept
 *  while the next page loads, as the sidebar keeps its menu. */
const TopContext = memo(function TopContext({ onNavigate }: { onNavigate: () => void }) {
  const { t } = useTranslation("nav");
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
  if (area === "admin") return <AreaCard tile={<span className="tile area-tile"><Shield size={13} /></span>} name={t("menu.admin_area")} short={t("area.admin_short")} title={t("area.admin_hint")} />;
  if (area === "settings" && user) return <AreaCard tile={<Avatar name={user.name || user.username} username={user.username} src={user.avatar_url ?? null} />} name={t("your_settings")} short={t("area.settings_short")} title={`@${user.username}`} />;
  return null;
});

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

/** A section's note on a phone's bar: a dot on its icon, in the note's tone (the drawer and the
 *  More sheet say it in words); assistive tech reads it after the section's name. */
function BarDot({ note }: { note?: SideNote }) {
  return note ? <span className={`bar-dot ${note.tone ?? "info"}`} aria-hidden="true" /> : null;
}

function BarLink({ item, onPages, note }: { item: Item; onPages: (item: Item) => void; note?: SideNote }) {
  const here = isCurrent(item, useLocation().pathname);
  const on = isCurrent(item, useHeading());
  const pf = usePrefetch(item.prefetch ?? null, item.to);
  return (
    <Link
      to={item.to}
      {...pf}
      className={`bottom-bar-item${on ? " active" : ""}`}
      aria-current={on ? "page" : undefined}
      title={item.short && item.label}
      onClick={(e) => {
        // the section you are in, tapped again: its own pages, in the drawer
        if (!here || !hasSubMenu(item)) return;
        e.preventDefault();
        onPages(item);
      }}
    >
      <span className="bottom-bar-icon">
        {item.icon}
        <BarDot note={note} />
      </span>
      <span className="bottom-bar-label">{item.short ?? item.label}</span>
      {note && <span className="visually-hidden">: {note.text}</span>}
    </Link>
  );
}

/** The bar at the bottom of a small screen (BAR_SIZE); hidden on a wide one (styles.css).
 *  More slides up a sheet with the other sections, under the bar, which stays: tapped again,
 *  More closes it, and so do the dimmed page, Escape, a page chosen and the drawer (☰). */
function BottomBar({
  items,
  notes,
  label,
  onPages,
  drawerOpen,
}: {
  items: Item[];
  notes: Record<string, SideNote>;
  label: string;
  onPages: (item: Item) => void;
  drawerOpen: boolean;
}) {
  const { t } = useTranslation("nav");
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
  // More's dot: the most pressing note of the sections it holds
  const restNote = mostPressing(rest.map((it) => sectionNote(it, notes)));
  return (
    <>
      {rest.length > 0 && (
        <>
          <div className={`more-scrim${more ? " open" : ""}`} onClick={() => setMore(false)} aria-hidden="true" />
          <div ref={sheet} id="more-sheet" className={`more-sheet${more ? " open" : ""}`} role="dialog" aria-label={t("more_in", { name: label })} inert={!more}>
            <span className="more-sheet-grip" aria-hidden="true" />
            <h2 className="more-sheet-title">{t("more_in", { name: label })}</h2>
            <nav className="side-items" aria-label={t("more_in", { name: label })}>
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
      <nav className="bottom-bar" aria-label={label}>
        {shown.map((it) => (
          <BarLink key={it.to + it.label} item={it} onPages={onPages} note={sectionNote(it, notes)} />
        ))}
        {rest.length > 0 && <MoreButton ref={moreBtn} holds={rest} note={restNote} open={more} onClick={() => setMore(!more)} />}
      </nav>
    </>
  );
}

/** The bar's More, lit while the page is one of the sections it holds, or its sheet is open. */
function MoreButton({ ref, holds, note, open, onClick }: { ref: Ref<HTMLButtonElement>; holds: Item[]; note?: SideNote; open: boolean; onClick: () => void }) {
  const { t } = useTranslation("nav");
  const heading = useHeading();
  const on = open || holds.some((it) => isCurrent(it, heading));
  return (
    <button ref={ref} type="button" className={`bottom-bar-item${on ? " active" : ""}`} aria-expanded={open} aria-controls="more-sheet" onClick={onClick}>
      <span className="bottom-bar-icon">
        <Ellipsis size={16} aria-hidden />
        <BarDot note={note} />
      </span>
      <span className="bottom-bar-label">{t("more")}</span>
      {note && <span className="visually-hidden">: {note.text}</span>}
    </button>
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
/** How old the notes may be when the page changes inside the project before they are read again. */
const NOTE_FRESH_MS = 10_000;

function useSideNotes(p: S["ProjectDetail"] | null, ref: string, sections: Item[]): Record<string, SideNote> {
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
  // a schedule still on, whose last run failed: nobody watches it run
  const broken = a?.failed_schedules ?? [];
  if (broken.length) note(`${web}/-/pipeline_schedules`, { text: broken.length > 1 ? t("notes.failed_count", { count: broken.length }) : t("notes.failed", { name: broken[0] }), tone: "danger" });
  const files = drafts.data ? Object.keys(drafts.data.drafts).length : 0;
  if (files > 0) note(filesTo, { text: t("notes.not_committed", { count: files }), tone: "warn" });
  held.current = { id, notes };
  return notes;
}

/** The most pressing of some notes (a failure, then what waits, then the rest), the first
 *  among equals. */
function mostPressing(list: (SideNote | undefined)[]): SideNote | undefined {
  const rank = (n: SideNote) => (n.tone === "danger" ? 0 : n.tone === "warn" ? 1 : 2);
  return list.filter((n): n is SideNote => !!n).sort((a, b) => rank(a) - rank(b))[0];
}

/** A section's note in the project's menu: the most pressing of its pages'. */
function sectionNote(section: Item, notes: Record<string, SideNote>): SideNote | undefined {
  return mostPressing([section.to, ...(section.children ?? []).map((c) => c.to)].map((to) => notes[to]));
}

/** The menu entries the frame names a page by: a project's sections, a group's pages, the
 *  admin area's or your settings' pages. */
function frameItems(nav: Nav, area: Area | null): Item[] {
  if (nav.kind === "project") return projectItems(nav.project, nav.ref ?? nav.project.default_branch ?? "main");
  if (nav.kind === "group") return groupItems(nav.group);
  if (area === "admin") return adminItems();
  if (area === "settings") return profileItems();
  return [];
}

/** The page's names the menu shows beside it, for the page's own head (ListHead), which
 *  then leaves its title to assistive tech: the section's pages' heading and the page's entry
 *  in a sub-menu, else the page's entry. None while the menu shows no words: folded, or on a
 *  small screen, where it is a drawer. What the menu does on a page does not show a title in
 *  place, which would push the page down under the pointer: a fold counts from the next page. */
function useFrameNames(sub: SubMenu, folded: boolean, narrow: boolean): string[] {
  const { nav, area } = useShellView();
  const { pathname } = useLocation();
  const [fold, setFold] = useState({ pathname, folded });
  if (fold.pathname !== pathname) setFold({ pathname, folded });
  const words = !narrow && !(fold.pathname === pathname ? fold.folded : folded);
  let said: (Item | undefined)[] = [];
  if (words) {
    const pages = sub.open;
    if (nav.kind === "project") said = pages ? [pages, pages.children?.find((c) => isCurrent(c, pathname))] : [sub.route];
    else if (nav.kind === "group" && pages) said = [pages, pages.children?.find((c) => isCurrent(c, pathname))];
    else said = [frameItems(nav, area).find((it) => isCurrent(it, pathname))];
  }
  // in English and as the menu says it: a page not translated yet gives itself the first
  const key = said.flatMap((it) => (it ? [nameOf(it), it.label] : [])).join("\n");
  return useMemo(() => (key ? key.split("\n") : []), [key]);
}

function Sidebar({
  collapsed,
  setCollapsed,
  mobileOpen,
  closeMobile,
  openMobile,
  sub,
}: {
  collapsed: boolean;
  setCollapsed: (c: boolean) => void;
  mobileOpen: boolean;
  closeMobile: () => void;
  /** the drawer opens and stays open as the page changes once (a section chosen in it) */
  openMobile: (keep?: boolean) => void;
  sub: SubMenu;
}) {
  const { t } = useTranslation(["nav", "common"]);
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
  const recents = global && user && !hold ? sayOwners(recentItems(recent, mine.data)) : [];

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
  const back = global || pending ? null : up ? { to: `/${up.full_path}`, label: up.name, title: t("back_to", { name: up.name }) } : { to: "/", label: t("menu.home"), title: t("common:back_to_home") };
  const open = nav.kind === "project" || nav.kind === "group" ? sub.open : null;
  // back to home: its page and the main menu's lists, so the menu slides in whole
  const backPf = usePrefetch(up ? { kind: "group", id: up.id, path: up.full_path } : back ? { kind: "home" } : null);

  // the level shown, and how the menu came in when it changed (derived while rendering)
  const level = levelOf(nav, area, open ? nameOf(open) : undefined);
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
  const notes = useSideNotes(nav.kind === "project" ? nav.project : null, ref, sections);
  // what you are in is named by the card in the top bar (TopContext); a section's pages
  // under its name
  if (nav.kind === "project" && open) {
    // under the section's name, but for those with a heading of their own (its registries)
    items = (sections.find((it) => nameOf(it) === nameOf(open))?.children ?? []).map((c) => ({ ...c, group: c.group ?? open.label }));
  } else if (nav.kind === "project") {
    items = sections;
  } else if (nav.kind === "group") {
    // its settings' pages under their name, as a project's section's
    const entries = groupItems(nav.group);
    items = open ? (entries.find((it) => nameOf(it) === nameOf(open))?.children ?? []).map((c) => ({ ...c, group: open.label })) : entries;
  } else if (area === "admin") {
    items = adminItems();
  } else if (area === "settings" && user) {
    items = profileItems();
  } else if (pending || hold) {
    items = [];
  } else if (!user) {
    // signed out: what is public
    items = [{ to: "/explore", label: t("menu.explore"), icon: <Compass size={16} /> }];
  } else {
    items = [
      { to: "/", label: t("menu.home"), icon: <Home size={16} />, end: true, count: waiting },
      // your projects, your organizations and what others share (Explore): one page, three tabs
      { to: "/dashboard/projects", label: t("menu.projects"), icon: <FolderGit2 size={16} />, match: /^\/(dashboard\/(projects|groups)|explore)\/?$/ },
      ...(user.is_admin ? [{ to: "/admin", label: t("menu.admin_area"), icon: <Shield size={16} />, match: /^\/admin(\/|$)/ }] : []),
    ];
  }
  // the project's own management (Analytics, Members, Settings) at the bottom of its menu, and
  // of a section's too: a click away from any page of the project (the open one's pages are
  // the menu itself)
  const low =
    nav.kind === "project"
      ? sections.filter((it) => it.bottom && !(open && nameOf(it) === nameOf(open)))
      : // a group's settings keep its other pages at the bottom the same way (its Overview is Back)
        nav.kind === "group" && open
        ? groupItems(nav.group).filter((it) => !it.end && nameOf(it) !== nameOf(open))
        : [];
  const high = nav.kind === "project" && !open ? items.filter((it) => !it.bottom) : items;
  // the entries in runs under their heading (a section's pages, the admin area's), as they come
  const runs = high.reduce<{ label?: string; items: Item[] }[]>((runs, it) => {
    const last = runs.at(-1);
    if (last && last.label === it.group) last.items.push(it);
    else runs.push({ label: it.group, items: [it] });
    return runs;
  }, []);
  // the group one adds to, there with its "+" before it has an entry
  const adds = open ? sections.find((it) => nameOf(it) === nameOf(open))?.adds : undefined;
  if (adds && !runs.some((run) => run.label === adds.group)) runs.push({ label: adds.group, items: [] });

  // `top`: one of the project's sections (its menu's, or the bottom of a section's)
  const link = (it: Item, top = !open) => {
    // a section with pages of its own: its first one, and its pages in the menu
    const deeper = (nav.kind === "project" || nav.kind === "group") && top && hasSubMenu(it);
    const choose = (e: React.MouseEvent) => {
      // opened in another tab (a modified click): this one's menu stays
      if (e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
      focusIn.current = true;
      // its first page on screen already: the menu alone changes. Else it does as that page comes
      // (useSubMenu), not while the one being left still shows
      if (it.to === pathname) sub.openSub(nameOf(it));
      // the drawer stays open on its pages
      if (mobileOpen) openMobile(it.to !== pathname);
    };
    const note = nav.kind !== "project" ? undefined : top ? sectionNote(it, notes) : notes[it.to];
    return <SideLink key={it.to + it.label} item={it} collapsed={c} onNavigate={deeper ? choose : closeMobile} note={note} />;
  };
  // what a sub-menu's Back leads to: the project's or the group's Overview (a user's namespace: its projects)
  const home = nav.kind === "project" ? { name: nav.project.name, path: nav.project.full_path, label: t("menu.overview") } : nav.kind === "group" ? { name: nav.group.name, path: nav.group.full_path, label: nav.group.kind === "user" ? t("menu.projects") : t("menu.overview") } : null;
  const backLink =
    home && open ? (
      // back to the project or group: its Overview, whose menu is its own (useSubMenu)
      <Link
        to={`/${home.path}`}
        className="side-link back"
        onClick={() => {
          focusIn.current = true;
          closeMobile();
        }}
        title={t("back_to_page", { name: home.name, page: home.label })}
        aria-label={t("back_to_page", { name: home.name, page: home.label })}
      >
        <ChevronLeft size={16} />
        <span className="side-label grow">{home.label}</span>
      </Link>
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
      <aside ref={aside} className={`sidebar ${c ? "collapsed" : ""} ${mobileOpen ? "open" : ""}`} aria-label={t("navigation")} data-tip-side={c ? "right" : undefined}>
        {/* one level of the menu: a new one comes in sliding (levelOf) */}
        <div key={level.key} className={`side-level${shown.key === level.key && shown.enter ? ` ${shown.enter}` : ""}`}>
          {backLink}
          <nav className="side-items">
            {runs.map((run, i) =>
              run.label ? (
                // a section's second heading (its registries) after a rule
                <SideGroup key={run.label} label={run.label} ruled={!!open && i > 0} action={adds?.group === run.label && <AddTo {...adds} hidden={c} />}>
                  {run.items.map((it) => link(it))}
                </SideGroup>
              ) : (
                run.items.map((it) => link(it))
              ),
            )}
            {recents.length > 0 && (
              <SideGroup label={t("lists.recent")}>
                {recents.map((it) => (
                  <SideLink key={it.to} item={it} collapsed={c} onNavigate={closeMobile} />
                ))}
              </SideGroup>
            )}
            {global && user && !hold && orgs.length > 0 && (
              <SideGroup label={t("menu.organizations")}>
                {orgs.slice(0, SIDE_GROUP_MAX).map((g) => (
                  <SideLink key={g.id} item={{ to: `/${g.full_path}`, label: g.name, title: g.full_path, icon: <Tile name={g.name} src={g.avatar_url} group />, end: true }} collapsed={c} onNavigate={closeMobile} />
                ))}
                {orgs.length > SIDE_GROUP_MAX && (
                  <SideLink item={{ to: "/dashboard/groups", label: t("lists.all_organizations", { count: orgs.length }), icon: <Ellipsis size={16} />, match: /(?!)/ }} collapsed={c} onNavigate={closeMobile} />
                )}
              </SideGroup>
            )}
            {/* over Collapse; on a short window, after the others */}
            {low.length > 0 && (
              <>
                <span className="side-push" aria-hidden="true" />
                <div className="side-bottom">{low.map((it) => link(it, true))}</div>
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
          notes={notes}
          label={nav.project.name}
          drawerOpen={mobileOpen}
          onPages={(it) => {
            sub.openSub(nameOf(it));
            openMobile();
          }}
        />
      )}
    </>
  );
}

function CollapseButton({ collapsed, setCollapsed }: { collapsed: boolean; setCollapsed: (c: boolean) => void }) {
  const { t } = useTranslation("nav");
  return (
    <button className="side-link collapse-btn" onClick={() => setCollapsed(!collapsed)} title={collapsed ? t("expand") : t("collapse_sidebar")} aria-label={collapsed ? t("expand") : t("collapse_sidebar")}>
      {collapsed ? <ChevronsRight size={16} /> : <ChevronsLeft size={16} />}
      <span className="side-label">{t("collapse")}</span>
    </button>
  );
}

/** Where the page is, past the project or group the top bar's card names (TopContext), and
 *  past its section and its entry in the section's pages: a page the menu lists needs no crumb. */
function Breadcrumbs() {
  const { t } = useTranslation("nav");
  const nav = useNav();
  const { pathname } = useLocation();
  let items = nav.kind === "pending" ? [] : (nav.crumbs ?? []);
  // a page names its section in English: compared so, then said as the menu says it
  const menu = items.length ? frameItems(nav, null) : [];
  const { section, tab } = sectionOf(menu, pathname);
  if (section && items.every((c) => [section, tab].some((it) => it && nameOf(it) === c.label))) items = [];
  if (items.length === 0) return <div className="grow" />;
  // a crumb that leads to a page of the menu, or that a section's own page is under; never one in
  // people's own words (a milestone's title)
  const pages = menu.flatMap((it) => [it, ...(it.children ?? [])].flatMap((p) => [p, ...(p.unlisted ?? [])]));
  const said = (c: { label: string; to?: string }) => pages.find((it) => nameOf(it) === c.label && c.to && `${it.to.split("?")[0]}/`.startsWith(`${c.to.split("?")[0]}/`))?.label ?? c.label;
  return (
    <nav className="breadcrumbs grow" aria-label={t("breadcrumb")}>
      {items.map((c, i) => (
        <span key={i} className="crumb">
          {i > 0 && <span className="sep">/</span>}
          {c.to && i < items.length - 1 ? <Link to={c.to}>{said(c)}</Link> : <span className={i === items.length - 1 ? "current" : ""}>{said(c)}</span>}
        </span>
      ))}
    </nav>
  );
}

export function ThemeButton() {
  const { t } = useTranslation("shell");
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
      title={t(`theme.button_hint.${theme}`)}
      aria-label={t(`theme.button.${theme}`)}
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

type Choice<T extends string> = { options: readonly { value: T; label: string; lang?: string }[]; value: T; onChange: (v: T) => void };

/** The choices of a menu's list, a check on the one made. */
function MenuChoices<T extends string>({ options, value, onChange }: Choice<T>) {
  return (
    <BMenu.RadioGroup value={value} onValueChange={(v) => onChange(v as T)}>
      {options.map((o) => (
        <BMenu.RadioItem key={o.value} value={o.value} className="dropdown-item" closeOnClick lang={o.lang}>
          <span className="grow">{o.label}</span>
          <BMenu.RadioItemIndicator className="row">
            <Check size={14} />
          </BMenu.RadioItemIndicator>
        </BMenu.RadioItem>
      ))}
    </BMenu.RadioGroup>
  );
}

/** A line of the avatar's menu that says what it sets and what that is now, and opens the list to
 *  choose from: beside the menu or, on a phone, which has no room there, under the line. */
function MenuSets<T extends string>({ icon, label, ...choice }: { icon: ReactNode; label: string } & Choice<T>) {
  const under = useMedia("(max-width: 600px)");
  return (
    <BMenu.SubmenuRoot>
      <BMenu.SubmenuTrigger className="dropdown-item">
        {icon}
        <span className="grow">{label}</span>
        <span className="muted">{choice.options.find((o) => o.value === choice.value)?.label ?? choice.value}</span>
        {under ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
      </BMenu.SubmenuTrigger>
      <BMenu.Portal>
        {/* beside: 4 px from the menu, its first line level with the one that opened it (a menu's edge is 5 px) */}
        <BMenu.Positioner className="positioner" {...(under ? { side: "bottom", align: "end", sideOffset: 2 } : { side: "inline-start", align: "start", sideOffset: 9, alignOffset: -5 })}>
          <BMenu.Popup className={under ? "dropdown under" : "dropdown"}>
            <MenuChoices {...choice} />
          </BMenu.Popup>
        </BMenu.Positioner>
      </BMenu.Portal>
    </BMenu.SubmenuRoot>
  );
}

/** The theme in the avatar's menu, on a phone (the top bar's button is not there: the project's
 *  name keeps its room). */
function ThemeChoice() {
  const { t } = useTranslation("shell");
  const { theme, setTheme } = useTheme();
  const options = (["system", "light", "dark"] as const).map((value) => ({ value, label: t(`theme.${value}`) }));
  return <MenuSets icon={<SunMoon size={15} />} label={t("theme.title")} options={options} value={theme} onChange={setTheme} />;
}

/** The languages, each by its own name; the choice is kept in this browser as the theme is. */
function useLanguages(): Choice<Language> {
  const { i18n } = useTranslation();
  const toast = useToast();
  return { options: LANGUAGES.map((l) => ({ ...l, lang: l.value })), value: i18n.language as Language, onChange: (l) => void setLanguage(l).catch(toast.error) };
}

/** The language in the avatar's menu, on every screen. */
function LanguageChoice() {
  const { t } = useTranslation();
  return <MenuSets icon={<Languages size={15} />} label={t("language")} {...useLanguages()} />;
}

/** The language where no one is signed in: a button of its own, beside the theme's. */
export function LanguageButton() {
  const { t } = useTranslation();
  const languages = useLanguages();
  return (
    <TopbarMenu
      trigger={
        <button className="icon-btn" title={t("language")} aria-label={t("language")}>
          <Languages size={16} />
        </button>
      }
    >
      <MenuChoices {...languages} />
    </TopbarMenu>
  );
}

function UserMenu() {
  const { t } = useTranslation(["shell", "nav"]);
  const { user, logout } = useSession();
  // a phone: the theme is in this menu (styles.css: the top bar's button goes at 600 px)
  const phone = useMedia("(max-width: 600px)");
  if (!user) return null;
  return (
    <TopbarMenu
      trigger={
        <button className="avatar-btn" title={user.username}>
          <Avatar name={user.name || user.username} username={user.username} src={user.avatar_url ?? null} />
        </button>
      }
    >
      {/* who is signed in; "Your profile" below goes to their page */}
      <div className="menu-head">
        <strong className="ellipsis">{user.name || user.username}</strong>
        <span className="faint small ellipsis">@{user.username}</span>
      </div>
      <MenuLink to={`/${user.username}`}>
        <User size={15} /> {t("nav:your_profile")}
      </MenuLink>
      <MenuLink to="/profile">
        <Settings size={15} /> {t("user_menu.settings")}
      </MenuLink>
      <MenuLink to="/profile/keys">
        <KeyRound size={15} /> {t("user_menu.ssh_keys")}
      </MenuLink>
      <BMenu.Separator className="dropdown-sep" />
      {phone && <ThemeChoice />}
      <LanguageChoice />
      <BMenu.Separator className="dropdown-sep" />
      <BMenu.Item className="dropdown-item" onClick={() => logout()}>
        <LogOut size={15} /> {t("user_menu.sign_out")}
      </BMenu.Item>
    </TopbarMenu>
  );
}

/** While the account's address is unconfirmed: notifications wait for it. */
/** An administrator signed in as someone else: who, and a way back. */
function ImpersonationBanner() {
  const { t } = useTranslation("nav");
  const { user, impersonator } = useSession();
  const toast = useToast();
  if (!user || !impersonator) return null;
  return (
    <div className="banner impersonation-banner" role="status">
      <UserCheck size={16} />
      <span className="grow">
        <Trans t={t} i18nKey="banner.impersonation" values={{ username: user.username, admin: impersonator.username }} components={{ name: <strong>{user.name || user.username}</strong> }} />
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
        {t("banner.stop_impersonating")}
      </button>
    </div>
  );
}

/** The administrator's message for everyone (Admin > Settings); dismissed until it changes. */
function SiteBanner() {
  const { t } = useTranslation();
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
        aria-label={t("dismiss")}
        title={t("dismiss")}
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
  const { t } = useTranslation("nav");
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
      title: t("update.title"),
      text: t("update.text", { version: v }),
      action: url ? { label: t("update.notes"), href: url } : undefined,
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
  }, [v, url, announce, withdraw, t]);
  return null;
}

/** What is on screen could not be read again (the network, a restart): it stays, and a notice says so until it is. */
function MissedNotice() {
  const { t } = useTranslation("nav");
  const { announce, withdraw } = useToast();
  const { some, trying, again } = useMissed();
  const dismissed = useRef(false);
  useEffect(() => {
    if (!some) {
      dismissed.current = false;
      return withdraw("missed");
    }
    if (dismissed.current) return;
    announce({
      key: "missed",
      warn: true,
      title: t("missed.title"),
      text: t("missed.text"),
      action: { label: t("missed.again"), run: again, busy: trying },
      onDismiss: () => (dismissed.current = true),
    });
  }, [some, trying, again, announce, withdraw, t]);
  return null;
}

/** The bottom of the sidebar, for administrators: this server's version, and a newer one. */
function SideVersion() {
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

function EmailBanner() {
  const { t } = useTranslation("nav");
  const { user, emailEnabled } = useSession();
  // no email here: no link was sent, and none can be
  if (!user || user.email_verified !== false || !emailEnabled) return null;
  return (
    <div className="banner email-banner" role="status">
      <Mail size={16} />
      <span className="grow">
        <Trans t={t} i18nKey="banner.confirm_email" values={{ email: user.email }} components={{ strong: <strong /> }} />
      </span>
      <ResendLink />
    </div>
  );
}

function NewMenu() {
  const { t } = useTranslation("nav");
  const nav = useNav();
  const items = newItems(nav);
  const here = items.filter((i) => i.here);
  return (
    <TopbarMenu
      trigger={
        <button className="icon-btn" title={t("new.title")} aria-label={t("new.label")}>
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


/** What the top bar holds on every page: not drawn again with a page on its way, which is as often as
 *  its answers come (shell/arrive.ts). */
const TopActions = memo(function TopActions() {
  const { t } = useTranslation("nav");
  const { user } = useSession();
  if (!user) {
    return (
      <>
        <ThemeButton />
        <Link to="/login" className="btn small">
          {t("sign_in")}
        </Link>
      </>
    );
  }
  return (
    <>
      <button className="search-btn" onClick={() => openPalette()} aria-label={t("search_keys", { keys: MOD })}>
        <Search size={15} />
        <span className="search-label">{t("search")}</span>
        <kbd>{IS_MAC ? "⌘K" : "Ctrl K"}</kbd>
      </button>
      <NewMenu />
      <InboxBell />
      {/* on a phone, in the avatar's menu */}
      <span className="hide-narrow">
        <ThemeButton />
      </span>
      <UserMenu />
    </>
  );
});

/** What stands above any page when there is something to say, not drawn again with it either. */
const Banners = memo(function Banners() {
  return (
    <>
      <ImpersonationBanner />
      <UpdateNotice />
      <MissedNotice />
      <SiteBanner />
      <EmailBanner />
    </>
  );
});

/** Pages a signed-out visitor reaches to get in: they replace the top bar with their own frame. */
const AUTH_PATHS = ["/login", "/users/sign_up", "/setup", "/forgot-password", "/reset-password", "/verify-email"];

/** The id of the page's slide as the sidebar folds or unfolds, among its other animations. */
const SLIDE = "sidebar-slide";

/** Says that a page was chosen, as the click is made. By itself: the frame is not drawn again for it. */
function OnChosen({ then }: { then: () => void }) {
  const heading = useHeading();
  // eslint-disable-next-line react-hooks/exhaustive-deps
  useEffect(then, [heading]);
  return null;
}

/** The app frame: sidebar, slim top bar with breadcrumbs, and the page. */
export function Shell({ children }: { children: ReactNode }) {
  const { t } = useTranslation("nav");
  const { user } = useSession();
  const [collapsed, setCollapsedPref] = usePref("sidebar.collapsed", false);
  const [mobileOpen, setMobileOpen] = useState(false);
  const loc = useLocation();
  useSettleNav();
  // the drawer closes as a page is chosen (not once it is here: the drawer may be open again), but
  // once after a section chosen in it: it shows that section's pages
  const keepDrawer = useRef(false);
  const chosen = () => {
    if (keepDrawer.current) keepDrawer.current = false;
    else setMobileOpen(false);
  };
  const openMobile = (keep = false) => {
    keepDrawer.current = keep;
    setMobileOpen(true);
  };
  const closeMobile = () => {
    keepDrawer.current = false;
    setMobileOpen(false);
  };
  const hideDrawer = useCallback(() => setMobileOpen(false), []);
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
      <OnChosen then={chosen} />
      <header className="topbar">
        <button className="icon-btn mobile-only" onClick={() => setMobileOpen(!mobileOpen)} aria-label={t("open_navigation")}>
          <Menu size={18} />
        </button>
        <Link to="/" className="brand" aria-label={t("brand")}>
          <Logo size={24} />
          <span className="brand-name">Forgust</span>
        </Link>
        <TopContext onNavigate={hideDrawer} />
        <Breadcrumbs />
        <TopActions />
      </header>
      <div className={`scrim${mobileOpen ? " open" : ""}`} onClick={() => setMobileOpen(false)} aria-hidden="true" />
      <Sidebar collapsed={collapsed} setCollapsed={setCollapsed} mobileOpen={mobileOpen} closeMobile={closeMobile} openMobile={openMobile} sub={sub} />
      <main className="main" ref={mainRef}>
        <Banners />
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
  const { t } = useTranslation("nav");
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
          <Link to="/" className="brand" aria-label={t("brand")}>
            <Logo size={24} />
            Forgust
          </Link>
          <div className="grow" />
          <ThemeButton />
          <Link to="/login" className="btn small">
            {t("sign_in")}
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
        <button className="icon-btn mobile-only" aria-label={t("open_navigation")}>
          <Menu size={18} />
        </button>
        <Link to="/" className="brand" aria-label={t("brand")}>
          <Logo size={24} />
          <span className="brand-name">Forgust</span>
        </Link>
      </header>
      <aside className={`sidebar ${collapsed ? "collapsed" : ""}`} aria-label={t("navigation")}>
        <div className="spacer" />
        <CollapseButton collapsed={collapsed} setCollapsed={setCollapsed} />
      </aside>
      <main className="main">
        <Spinner page />
      </main>
    </div>
  );
}
