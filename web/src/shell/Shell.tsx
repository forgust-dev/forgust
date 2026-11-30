import { useEffect, useLayoutEffect, useRef, useState, type ReactElement, type ReactNode } from "react";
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
import { api, qs, type S } from "../api/client";
import { useSession, wasSignedIn } from "../session";
import { useToast } from "./toast";
import { usePref, useTheme } from "./theme";
import { openPalette } from "./palette";
import { useNav, useSettleNav, useSideView, type Area, type Nav } from "./nav";
import { HoverCards } from "../components/HoverCards";
import { Avatar, Spinner, Tile } from "../components/ui";
import { ResendLink } from "../components/ResendLink";
import { Logo } from "../components/Logo";
import { fetchers, keys, useMyGroups, useMyProjects, usePrefetch, useWork, type PrefetchTarget } from "../prefetch";
import { useRecentProjects, useRememberProject, type RecentProject } from "./recent";
import { ADMIN_ICONS, PROFILE_ICONS, areaItems, groupItems, newItems, projectItems, type Item } from "./navItems";
import { IS_MAC, MOD } from "./platform";
import { ADMIN_PAGES } from "../pages/adminPages";
import { PROFILE_PAGES } from "../pages/profilePages";
import { InboxBell } from "../components/Inbox";


function SideLink({ item, collapsed, onNavigate, sub }: { item: Item; collapsed: boolean; onNavigate: () => void; sub?: boolean }) {
  const loc = useLocation();
  const active = item.match ? item.match.test(loc.pathname) : undefined;
  const pf = usePrefetch(item.prefetch ?? null);
  return (
    <NavLink
      to={item.to}
      end={item.end}
      {...pf}
      onClick={onNavigate}
      title={collapsed ? (item.title ?? item.label) : item.title}
      className={({ isActive }) => `side-link ${sub ? "sub" : ""} ${(active ?? isActive) ? "active" : ""}`}
    >
      {item.icon}
      {/* kept while folded: the sidebar clips and fades them (styles.css) */}
      <span className="side-label grow">{item.label}</span>
      {item.count != null && item.count > 0 && <span className="side-label count">{item.count}</span>}
    </NavLink>
  );
}

/** A top-level entry, plus its sub-entries when its section is open. */
function SideEntry({ item, collapsed, onNavigate }: { item: Item; collapsed: boolean; onNavigate: () => void }) {
  const loc = useLocation();
  const open = !!item.match?.test(loc.pathname) && (item.children?.length ?? 0) > 1;
  return (
    <>
      <SideLink item={item} collapsed={collapsed} onNavigate={onNavigate} />
      {open && (
        // folded, not removed, while the sidebar is: it unfolds again with it
        <div className={`side-sub${collapsed ? " folded" : ""}`} inert={collapsed}>
          <div className="side-sub-inner">
            {item.children!.map((c) => (
              <SideLink key={c.to + c.label} item={c} collapsed={false} onNavigate={onNavigate} sub />
            ))}
          </div>
        </div>
      )}
    </>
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
function recentItems(recent: RecentProject[], mine: S["MyProject"][] | undefined): Item[] {
  const fresh = new Map((mine ?? []).map((p) => [p.id, p]));
  const seen = new Set<number>();
  const out: Item[] = [];
  for (const p of [...recent.map((r) => fresh.get(r.id) ?? r), ...(mine ?? [])]) {
    if (seen.has(p.id) || out.length >= SIDE_GROUP_MAX || ("archived" in p && p.archived)) continue;
    seen.add(p.id);
    out.push({ to: `/${p.full_path}`, label: p.name, title: p.full_path, icon: <Tile name={p.name} src={p.avatar_url} />, prefetch: { kind: "project", id: p.id, path: p.full_path } });
  }
  return out;
}

/** What the sidebar shows: the main menu (0), or a group or a project, the deeper the
 *  more groups it sits in. Going deeper slides the menu in from the right, back up from
 *  the left, and across (a sibling) it fades in. Pending (no menu yet), it just shows. */
function levelOf(nav: Nav, area: Area | null): { key: string; depth: number } {
  if (nav.kind === "project") return { key: `project-${nav.project.id}`, depth: 1 + nav.project.ancestors.length };
  if (nav.kind === "group") return { key: `group-${nav.group.id}`, depth: 1 + nav.group.ancestors.length };
  if (area) return { key: area, depth: 1 };
  if (nav.kind === "pending") return { key: "pending", depth: 0 };
  return { key: "global", depth: 0 };
}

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
 * first: home, the groups above it, your recent projects (this one left out), the search.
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
  const recents = recentItems(
    recent.filter((r) => r.id !== projectId),
    mine.data?.filter((p) => p.id !== projectId),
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
  const { nav } = useShellView();
  if (nav.kind === "project") {
    const p = nav.project;
    return <ContextSwitcher tile={<Tile name={p.name} src={p.avatar_url} />} name={p.name} ancestors={p.ancestors} title={p.full_path} projectId={p.id} onNavigate={onNavigate} />;
  }
  if (nav.kind === "group") {
    const g = nav.group;
    return <ContextSwitcher tile={<Tile name={g.name} src={g.avatar_url} group />} name={g.name} ancestors={g.ancestors} title={g.full_path} onNavigate={onNavigate} />;
  }
  return null;
}

/** On a small screen, a project's sections also sit in a bar at the bottom: all of them up
 *  to this many, else the first ones not kept for More (`bar: false`), one less, and More
 *  for the rest in the menu's order. ☰ still opens the whole menu, with each section's
 *  own pages. */
const BAR_SIZE = 5;

/** Whether the page is in what an entry leads to: its own pattern, else its address. */
function isCurrent(item: Item, pathname: string) {
  return item.match ? item.match.test(pathname) : !!matchPath({ path: item.to, end: !!item.end }, pathname);
}

function BarLink({ item }: { item: Item }) {
  const { pathname } = useLocation();
  const pf = usePrefetch(item.prefetch ?? null);
  const on = isCurrent(item, pathname);
  return (
    <Link to={item.to} {...pf} className={`bottom-bar-item${on ? " active" : ""}`} aria-current={on ? "page" : undefined}>
      {item.icon}
      <span className="bottom-bar-label">{item.label}</span>
    </Link>
  );
}

/** A section in More's menu. */
function MoreLink({ item }: { item: Item }) {
  const { pathname } = useLocation();
  const pf = usePrefetch(item.prefetch ?? null);
  return (
    <BMenu.LinkItem className="dropdown-item" closeOnClick render={<Link to={item.to} aria-current={isCurrent(item, pathname) ? "page" : undefined} />} {...pf}>
      {item.icon}
      <span className="grow ellipsis">{item.label}</span>
    </BMenu.LinkItem>
  );
}

/** The bar at the bottom of a small screen (BAR_SIZE); hidden on a wide one (styles.css). */
function BottomBar({ items, label }: { items: Item[]; label: string }) {
  const { pathname } = useLocation();
  if (!items.length) return null;
  const fits = items.length <= BAR_SIZE;
  const shown = fits ? items : items.filter((it) => it.bar !== false).slice(0, BAR_SIZE - 1);
  const rest = items.filter((it) => !shown.includes(it));
  return (
    <nav className="bottom-bar" aria-label={label}>
      {shown.map((it) => (
        <BarLink key={it.to + it.label} item={it} />
      ))}
      {rest.length > 0 && (
        <BMenu.Root modal={false}>
          {/* lit while the page is one of the sections it holds */}
          <BMenu.Trigger className={`bottom-bar-item${rest.some((it) => isCurrent(it, pathname)) ? " active" : ""}`}>
            <Ellipsis size={16} aria-hidden />
            <span className="bottom-bar-label">More</span>
          </BMenu.Trigger>
          <BMenu.Portal>
            <BMenu.Positioner className="positioner" side="top" align="end" sideOffset={10}>
              <BMenu.Popup className="dropdown bottom-bar-menu">
                {rest.map((it) => (
                  <MoreLink key={it.to + it.label} item={it} />
                ))}
              </BMenu.Popup>
            </BMenu.Positioner>
          </BMenu.Portal>
        </BMenu.Root>
      )}
    </nav>
  );
}

function Sidebar({ collapsed, setCollapsed, mobileOpen, closeMobile }: { collapsed: boolean; setCollapsed: (c: boolean) => void; mobileOpen: boolean; closeMobile: () => void }) {
  const { user } = useSession();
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
  // opened on a project's or a group's address: no menu until its context comes
  const pending = nav.kind === "pending" && !area;
  const work = useWork(!!user && global);
  const waiting = work.data ? work.data.todos_pending : undefined;
  const c = collapsed && !mobileOpen;
  useRememberProject(user?.id, nav.kind === "project" ? nav.project : null);
  const recent = useRecentProjects(user?.id);
  const mine = useMyProjects("", !!user && global);
  // your organizations: the top-level groups you belong to, not every one you may see
  const groups = useMyGroups(!!user && global);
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
  // back to home: its page and the main menu's lists, so the menu slides in whole
  const backPf = usePrefetch(up ? { kind: "group", id: up.id, path: up.full_path } : back ? { kind: "home" } : null);

  // the level shown, and how the menu came in when it changed (derived while rendering)
  const level = levelOf(nav, area);
  const [shown, setShown] = useState(() => ({ ...level, since: Date.now(), enter: "" }));
  if (shown.key !== level.key) {
    const settled = Date.now() - shown.since > SETTLED_MS;
    // the first menu of a page opened from its address just shows: nothing was left
    const enter = !settled || shown.key === "pending" ? "" : level.depth > shown.depth ? "in-deeper" : level.depth < shown.depth ? "in-back" : "in-across";
    setShown({ ...level, since: Date.now(), enter });
  }

  let header: ReactNode = null;
  let items: Item[];
  // a project's or a group's card is in the top bar (TopContext); an area's stays here
  if (nav.kind === "project") {
    items = projectItems(nav.project, nav.ref ?? nav.project.default_branch ?? "main", mrs.data?.opened, issues.data?.opened);
  } else if (nav.kind === "group") {
    items = groupItems(nav.group);
  } else if (area === "admin") {
    header = (
      <div className="side-context area" title="The instance's administration">
        <span className="tile area-tile" aria-hidden="true">
          <Shield size={16} />
        </span>
        <span className="side-context-text">
          <span className="side-context-kind">Instance</span>
          <span className="ellipsis">Admin area</span>
        </span>
      </div>
    );
    items = areaItems("/admin", ADMIN_PAGES, ADMIN_ICONS);
  } else if (area === "settings" && user) {
    header = (
      <div className="side-context area" title={`@${user.username}`}>
        <Avatar name={user.name || user.username} src={user.avatar_url} />
        <span className="side-context-text">
          <span className="side-context-kind">Account</span>
          <span className="ellipsis">Your settings</span>
        </span>
      </div>
    );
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

  return (
    <>
      {/* folded, its icons' tips show beside the rail rather than over the page */}
      <aside className={`sidebar ${c ? "collapsed" : ""} ${mobileOpen ? "open" : ""}`} aria-label="Navigation" data-tip-side={c ? "right" : undefined}>
        {/* one level of the menu: a new one comes in sliding (levelOf) */}
        <div key={level.key} className={`side-level${shown.key === level.key && shown.enter ? ` ${shown.enter}` : ""}`}>
          {back && (
            <Link to={back.to} className="side-link back" {...backPf} onClick={closeMobile} title={back.title} aria-label={back.title}>
              <ChevronLeft size={16} />
              <span className="side-label grow">{back.label}</span>
            </Link>
          )}
          {header}
          <nav className="side-items">
            {items.map((it) => (
              <SideEntry key={it.to + it.label} item={it} collapsed={c} onNavigate={closeMobile} />
            ))}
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
                  <SideLink key={g.id} item={{ to: `/${g.full_path}`, label: g.name, title: g.full_path, icon: <Tile name={g.name} src={g.avatar_url} group /> }} collapsed={c} onNavigate={closeMobile} />
                ))}
                {orgs.length > SIDE_GROUP_MAX && (
                  <SideLink item={{ to: "/dashboard/groups", label: `All ${orgs.length} organizations`, icon: <Ellipsis size={16} />, match: /(?!)/ }} collapsed={c} onNavigate={closeMobile} />
                )}
              </SideGroup>
            )}
          </nav>
        </div>
        <div className="spacer" />
        <CollapseButton collapsed={collapsed} setCollapsed={setCollapsed} />
        <div inert={c}>
          <SideVersion />
        </div>
      </aside>
      {nav.kind === "project" && <BottomBar items={items} label={nav.project.name} />}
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

/** Where the page is, past the project or group the top bar's card names (TopContext). */
function Breadcrumbs() {
  const nav = useNav();
  const items = nav.kind === "project" || nav.kind === "group" ? (nav.crumbs ?? []) : [];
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
  useEffect(() => setMobileOpen(false), [loc.pathname]);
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
  if (!user) {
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
          <SiteBanner />
          {children}
        </main>
      </>
    );
  }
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
        <button className="search-btn" onClick={() => openPalette()} aria-label={`Search or go to (${MOD}+K)`}>
          <Search size={15} />
          <span className="search-label">Search or go to…</span>
          <kbd>{IS_MAC ? "⌘K" : "Ctrl K"}</kbd>
        </button>
        <NewMenu />
        <InboxBell />
        <ThemeButton />
        <UserMenu />
      </header>
      {mobileOpen && <div className="scrim" onClick={() => setMobileOpen(false)} />}
      <Sidebar collapsed={collapsed} setCollapsed={setCollapsed} mobileOpen={mobileOpen} closeMobile={() => setMobileOpen(false)} />
      <main className="main" ref={mainRef}>
        <ImpersonationBanner />
        <UpdateNotice />
        <SiteBanner />
        <EmailBanner />
        {children}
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
