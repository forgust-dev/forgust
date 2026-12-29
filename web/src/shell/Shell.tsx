import { memo, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactElement, type ReactNode } from "react";
import { Menu as BMenu } from "@base-ui/react/menu";
import { Link, useLocation } from "react-router-dom";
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
import { api, qs, type S } from "../api/client";
import { useSession, wasSignedIn } from "../session";
import { useToast } from "./toast";
import { usePref, useTheme } from "./theme";
import { LANGUAGES, setLanguage, type Language } from "../i18n";
import { openPalette } from "./palette";
import { useNav, useSettleNav, useSideView, type Area, type Nav } from "./nav";
import { HoverCards } from "../components/HoverCards";
import { Avatar, FrameNames, Spinner, Tile } from "../components/ui";
import { ResendLink } from "../components/ResendLink";
import { Logo } from "../components/Logo";
import { fetchers, keys, useMyGroups, useMyProjects, usePrefetch, useStarred, useWork, type PrefetchTarget } from "../prefetch";
import { useRecentProjects, useRememberProject, type RecentProject } from "./recent";
import { AddTo, isCurrent, Named, sectionNote, sectionOf, SideLink, SideVersion, useSideNotes, useUpdateStatus, type SideNote } from "./menu";
import { adminItems, areaItem, groupItems, hasSubMenu, mainItems, nameOf, newItems, profileItems, projectItems, type Item } from "./navItems";
import { useMedia, useNarrow } from "./media";
import { PhoneBar, PhoneHead, placeOf, type Place } from "./Phone";
import { IS_MAC, MOD } from "./platform";
import { InboxBell } from "../components/Inbox";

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
    items,
    ref,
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
function SwitchLink({ to, icon, label, owner, title, prefetch }: { to: string; icon: ReactNode; label: string; owner?: string; title?: string; prefetch?: PrefetchTarget }) {
  const pf = usePrefetch(prefetch ?? null, to);
  return (
    <BMenu.LinkItem className="dropdown-item" closeOnClick render={<Link to={to} />} title={title} {...pf}>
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
}: {
  tile: ReactNode;
  name: string;
  ancestors: S["Breadcrumb"][];
  title: string;
  projectId?: number;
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
            {/* signed out, Home is only the way in: what is public */}
            {user ? <SwitchLink to="/" icon={<Home size={15} />} label={t("menu.home")} /> : <SwitchLink to="/explore" icon={<Compass size={15} />} label={t("menu.explore")} />}
            {/* the groups it sits in, from the top: the breadcrumbs start after the card */}
            {ancestors.map((a) => (
              <SwitchLink key={a.id} to={`/${a.full_path}`} icon={<Tile name={a.name} group />} label={a.name} title={a.full_path} />
            ))}
            {starred.length > 0 && (
              <>
                <BMenu.Separator className="dropdown-sep" />
                <BMenu.Group>
                  <BMenu.GroupLabel className="select-label">{t("lists.starred")}</BMenu.GroupLabel>
                  {starred.map((it) => (
                    <SwitchLink key={it.to} to={it.to} icon={it.icon} label={it.label} owner={it.owner} title={it.title} prefetch={it.prefetch} />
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
                    <SwitchLink key={it.to} to={it.to} icon={it.icon} label={it.label} owner={it.owner} title={it.title} prefetch={it.prefetch} />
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
const TopContext = memo(function TopContext() {
  const { t } = useTranslation("nav");
  const { user } = useSession();
  const { nav, area } = useShellView();
  if (nav.kind === "project") {
    const p = nav.project;
    return <ContextSwitcher tile={<Tile name={p.name} src={p.avatar_url} />} name={p.name} ancestors={p.ancestors} title={p.full_path} projectId={p.id} />;
  }
  if (nav.kind === "group") {
    const g = nav.group;
    return <ContextSwitcher tile={<Tile name={g.name} src={g.avatar_url} group />} name={g.name} ancestors={g.ancestors} title={g.full_path} />;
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
 *  in a sub-menu, else the page's entry; on a small screen, its section's and its own where the
 *  tabs over it say them (`place`). None while the menu shows no words, folded. What the menu does on a
 *  page does not show a title in place, which would push the page down under the pointer: a fold
 *  counts from the next page. */
function useFrameNames(sub: SubMenu, folded: boolean, narrow: boolean, place: Place | null): string[] {
  const { nav, area } = useShellView();
  const { pathname } = useLocation();
  const [fold, setFold] = useState({ pathname, folded });
  if (fold.pathname !== pathname) setFold({ pathname, folded });
  const words = !(fold.pathname === pathname ? fold.folded : folded);
  let said: (Item | undefined)[] = [];
  if (narrow) said = place && "tabs" in place ? [place.tabs, place.at] : [];
  else if (words) {
    const pages = sub.open;
    if (nav.kind === "project") said = pages ? [pages, pages.children?.find((c) => isCurrent(c, pathname))] : [sub.route];
    else if (nav.kind === "group" && pages) said = [pages, pages.children?.find((c) => isCurrent(c, pathname))];
    else said = [frameItems(nav, area).find((it) => isCurrent(it, pathname))];
  }
  // in English and as the menu says it: a page not translated yet gives itself the first
  const key = said.flatMap((it) => (it ? [nameOf(it), it.label] : [])).join("\n");
  return useMemo(() => (key ? key.split("\n") : []), [key]);
}

/** The menu at the side (on a small screen there is none: Phone.tsx). */
function Sidebar({ collapsed: c, setCollapsed, sub, notes }: { collapsed: boolean; setCollapsed: (c: boolean) => void; sub: SubMenu; notes: Record<string, SideNote> }) {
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
  const sections = nav.kind === "project" ? projectItems(nav.project, sub.ref, mrs.data?.opened, issues.data?.opened) : [];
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
    };
    const note = nav.kind !== "project" ? undefined : top ? sectionNote(it, notes) : notes[it.to];
    return <SideLink key={it.to + it.label} item={it} collapsed={c} onNavigate={deeper ? choose : undefined} note={note} />;
  };
  // what a sub-menu's Back leads to: the project's or the group's Overview (a user's namespace: its projects)
  const home = nav.kind === "project" ? { name: nav.project.name, path: nav.project.full_path, label: t("menu.overview") } : nav.kind === "group" ? { name: nav.group.name, path: nav.group.full_path, label: nav.group.kind === "user" ? t("menu.projects") : t("menu.overview") } : null;
  const backLink =
    home && open ? (
      // back to the project or group: its Overview, whose menu is its own (useSubMenu)
      <Link
        to={`/${home.path}`}
        className="side-link back"
        onClick={() => (focusIn.current = true)}
        title={t("back_to_page", { name: home.name, page: home.label })}
        aria-label={t("back_to_page", { name: home.name, page: home.label })}
      >
        <ChevronLeft size={16} />
        <span className="side-label grow">{home.label}</span>
      </Link>
    ) : (
      back && (
        <Link to={back.to} className="side-link back" {...backPf} title={back.title} aria-label={back.title}>
          <ChevronLeft size={16} />
          <span className="side-label grow">{back.label}</span>
        </Link>
      )
    );

  return (
    <>
      {/* folded, its icons' tips show beside the rail rather than over the page */}
      <aside ref={aside} className={`sidebar ${c ? "collapsed" : ""}`} aria-label={t("navigation")} data-tip-side={c ? "right" : undefined}>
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
                  <SideLink key={it.to} item={it} collapsed={c} />
                ))}
              </SideGroup>
            )}
            {global && user && !hold && orgs.length > 0 && (
              <SideGroup label={t("menu.organizations")}>
                {orgs.slice(0, SIDE_GROUP_MAX).map((g) => (
                  <SideLink key={g.id} item={{ to: `/${g.full_path}`, label: g.name, title: g.full_path, icon: <Tile name={g.name} src={g.avatar_url} group />, end: true }} collapsed={c} />
                ))}
                {orgs.length > SIDE_GROUP_MAX && (
                  <SideLink item={{ to: "/dashboard/groups", label: t("lists.all_organizations", { count: orgs.length }), icon: <Ellipsis size={16} />, match: /(?!)/ }} collapsed={c} />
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
        <CollapseButton collapsed={c} setCollapsed={setCollapsed} />
        <div inert={c}>
          <SideVersion />
        </div>
      </aside>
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

/** The app frame: sidebar (on a small screen, the bar at the bottom), slim top bar with breadcrumbs, and the page. */
export function Shell({ children }: { children: ReactNode }) {
  const { t } = useTranslation("nav");
  const { user } = useSession();
  const [collapsed, setCollapsedPref] = usePref("sidebar.collapsed", false);
  const loc = useLocation();
  useSettleNav();
  const { nav, area } = useShellView();
  const project = nav.kind === "project" ? nav.project : null;
  useRememberProject(user?.id, project);
  const sub = useSubMenu(nav);
  const notes = useSideNotes(project, sub.ref, sub.items);
  const narrow = useNarrow();
  const place = narrow ? placeOf(area ? areaItem(area) : sub.route, loc) : null;
  const names = useFrameNames(sub, collapsed, narrow, place);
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
  // the sign-in pages are full screen: they bring their own frame (AuthLayout)
  if (!user && AUTH_PATHS.includes(loc.pathname)) {
    return (
      <main className="main-solo">
        <SiteBanner />
        {children}
      </main>
    );
  }
  // a person's space has its pages under the main ones; signed out, those are for who signs in
  const group = nav.kind === "group" && nav.group.kind === "group" ? nav.group : null;
  const main = user && nav.kind !== "pending" ? mainItems(user) : [];
  // signed out, the same frame: what is public (Explore, a public project's sections and pages)
  return (
    <div className={`app ${collapsed ? "side-collapsed" : ""}`}>
      <header className="topbar">
        <Link to="/" className="brand" aria-label={t("brand")}>
          <Logo size={24} />
          <span className="brand-name">Forgust</span>
        </Link>
        <TopContext />
        <Breadcrumbs />
        <TopActions />
      </header>
      {narrow ? (
        <PhoneBar items={project || group ? sub.items : main} notes={notes} label={(project ?? group)?.name ?? t("navigation")} />
      ) : (
        <Sidebar collapsed={collapsed} setCollapsed={setCollapsed} sub={sub} notes={notes} />
      )}
      <main className="main" ref={mainRef}>
        <Banners />
        <PhoneHead place={place} notes={notes} />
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
