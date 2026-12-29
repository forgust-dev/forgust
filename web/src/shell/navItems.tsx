import type { ReactNode } from "react";
import {
  Bell,
  Blocks,
  Boxes,
  Building2,
  CalendarClock,
  ChartColumn,
  CircleDot,
  Code2,
  Compass,
  DatabaseBackup,
  FileKey,
  Files,
  FolderGit2,
  FolderOpen,
  GitBranch,
  GitCommitHorizontal,
  Globe,
  Gauge,
  GitMerge,
  HardDrive,
  HeartPulse,
  Home,
  Import,
  KeyRound,
  LayoutDashboard,
  ListChecks,
  LockKeyhole,
  MonitorSmartphone,
  Palette,
  Plus,
  RefreshCw,
  Rocket,
  ScrollText,
  Server,
  Settings,
  Shield,
  ShieldAlert,
  ShieldCheck,
  ShipWheel,
  Sparkles,
  Tag,
  Tags,
  Ticket,
  User,
  Users,
  Vault,
  Webhook,
  Workflow,
  Milestone,
  Bot,
} from "lucide-react";
import i18next from "i18next";
import "../i18n";
import en from "../locales/en/nav.json";
import { refLink, type S, filesLink } from "../api/client";
import type { PrefetchTarget } from "../prefetch";
import type { Area, Nav } from "./nav";
import type { MenuItem } from "../components/controls";
import { DockerIcon, NpmIcon, PythonIcon, RustIcon } from "../components/brands";
import { registryLink } from "../components/registry";
import { SETTINGS_PAGES, SETTINGS_SECTIONS, groupSettingsPages, groupSettingsSections, settingsPath, type GroupSettingsSlug, type SettingsSlug } from "../pages/project/settingsPages";
import { ADMIN_FIRST, ADMIN_PAGES, type AdminPath } from "../pages/adminPages";
import { PROFILE_FIRST, PROFILE_PAGES, type ProfilePath } from "../pages/profilePages";

/** A nav entry. `children`: its section's own pages, the sub-menu the sidebar slides to while
 *  the page is in it (Sidebar); `unlisted`: pages of its section the sub-menu leaves to the
 *  pages leading to them, which the palette lists with its children. `title`: the entry's tip,
 *  folded or not (a project's full path); `prefetch`: what it opens; `words`: other names the
 *  palette finds it by. */
export type Item = {
  to: string;
  label: string;
  /** what it is called in English, whatever language `label` is in: which menu is open, and the
   *  names pages give themselves in the frame (their crumbs, their title), go by it */
  name?: string;
  /** what the phone's bar calls it, one word under its icon, where its label is two ("MR") */
  short?: string;
  /** what the page holds, under its name where the pages are a list (Phone.tsx, MenuPage) */
  about?: string;
  icon?: ReactNode;
  end?: boolean;
  count?: number;
  match?: RegExp;
  /** the page itself, where `match` also takes what one opens from it (an issue, a release): there a
   *  phone has its section's pages as tabs (Phone.tsx, PageTabs) */
  page?: RegExp;
  children?: Item[];
  /** too many pages for tabs (Settings): on a phone they are a list, at the section's address */
  listed?: boolean;
  unlisted?: Item[];
  title?: string;
  /** the group a project is in, said in grey after its name where the list has another of
   *  the same name (`sayOwners`) */
  owner?: string;
  prefetch?: PrefetchTarget;
  words?: string;
  /** the heading it sits under in the menu (the admin area's), its section's without one */
  group?: string;
  /** a group of the section's pages one adds to (its registries): its "+", with what that one is called
   *  and offers. There before the group has a page */
  adds?: { group: string; label: string; items: MenuItem[] };
  /** the project's own management (Members, Settings): under the other sections, at the
   *  bottom of the menu, and after a rule in More's sheet; listed last all the same */
  bottom?: boolean;
};

// the menus' words, in the language chosen as they are built: what builds them renders again when
// it changes (useTranslation)
const t = i18next.getFixedT(null, "nav");

/** An entry's two names (`Item`). */
const named = (key: keyof typeof en.menu) => ({ name: en.menu[key], label: t(`menu.${key}`) });

/** What an entry goes by: its English name, else (a project, a group) its own. */
export const nameOf = (it: Item) => it.name ?? it.label;

/** The same of what the "+" menu makes, and of a settings page. */
const namedNew = (key: keyof typeof en.new) => ({ name: en.new[key], label: t(`new.${key}`) });
const namedSettings = (p: { slug: SettingsSlug | GroupSettingsSlug; label: string }) => ({ name: p.label, label: t(`settings.${p.slug || "general"}`) });

/** What gives a machine access is searched for by the credential's name, or by what it is for. */
const MACHINE_WORDS = "deploy keys deploy tokens access tokens api bot server script docker helm kubernetes terraform clone credentials"; // not words: what the palette finds it by

/** What each settings page holds, for the palette ("webhooks" finds Integrations). */
const SETTINGS_WORDS: Partial<Record<SettingsSlug, string>> = {
  "": "rename archive delete visibility picture",
  repository: "protected branches tags push rules locked lfs mirrors",
  merge_requests: "approvals merge checks pipeline must succeed merge trains",
  ci_cd: "runners variables environments pages job token",
  automation: "security scanning dependency updates renovate ai review",
  // no "ssh": that is your own SSH keys, too often added as a deploy key
  machine_access: MACHINE_WORDS,
  integrations: "webhooks prometheus metrics",
};

/** Each settings page's icon: a sub-menu's entries have one each, for the folded rail. */
const SETTINGS_ICONS: Record<SettingsSlug, ReactNode> = {
  "": <Settings size={16} />,
  repository: <FolderGit2 size={16} />,
  merge_requests: <GitMerge size={16} />,
  ci_cd: <Workflow size={16} />,
  automation: <Sparkles size={16} />,
  machine_access: <KeyRound size={16} />,
  integrations: <Webhook size={16} />,
};

/** What each of a group's settings pages holds, for the palette, as a project's. */
const GROUP_SETTINGS_WORDS: Record<GroupSettingsSlug, string> = {
  "": "rename move delete visibility picture",
  organization: "policy two-factor storage quota",
  ci_cd: "runners variables",
  automation: "security scanning dependency updates renovate",
  machine_access: MACHINE_WORDS,
  integrations: "webhooks",
};

/** Each of a group's settings pages' icon, as a project's. */
const GROUP_SETTINGS_ICONS: Record<GroupSettingsSlug, ReactNode> = {
  "": <Settings size={16} />,
  organization: <Building2 size={16} />,
  ci_cd: <Workflow size={16} />,
  automation: <Sparkles size={16} />,
  machine_access: <KeyRound size={16} />,
  integrations: <Webhook size={16} />,
};

/** A settings page as an entry, at its own address (only that one: deeper ones are not found); General is also at
 *  `settings` alone, where the menu stands beside it (Phone.tsx, MenuPage). */
function settingsItem(web: string, page: { slug: SettingsSlug | GroupSettingsSlug; label: string }): Item {
  const at = `${web}/-/${settingsPath(page.slug)}`;
  const esc = web.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  return { to: at, ...namedSettings(page), match: new RegExp(page.slug ? `^${esc}/-/settings/${page.slug}/?$` : `^${esc}/-/settings(/general)?/?$`) };
}

/** The pages of a project's settings, as its menu lists them. */
export const settingsItems = (p: { full_path: string }): Item[] =>
  SETTINGS_PAGES.map((page) => ({ ...settingsItem(`/${p.full_path}`, page), icon: SETTINGS_ICONS[page.slug], words: SETTINGS_WORDS[page.slug], about: t(`settings_about.${page.slug || "general"}`) }));

/** The pages of a group's, as a project's. */
export const groupSettingsItems = (g: S["GroupDetail"]): Item[] =>
  groupSettingsPages(g).map((page) => ({ ...settingsItem(`/${g.full_path}`, page), icon: GROUP_SETTINGS_ICONS[page.slug], words: GROUP_SETTINGS_WORDS[page.slug], about: t(`group_settings_about.${page.slug || "general"}`) }));

/** Findings are for Developers and above: the Security entry, the Overview's triage. */
export const seesFindings = (p: S["ProjectDetail"]) => p.can_push || p.can_admin || ["developer", "maintainer", "owner"].includes(p.access_level);

/** The sections (a project's address's first segment) a reader without its code may open: the
 *  rest are its code's, CI's and what is built from them. The menu leaves the others out, and
 *  the project's page says why at their address (pages/project/Project.tsx). */
export const READ_WITHOUT_CODE = ["", "members", "issues", "labels", "milestones", "releases"];

/** Whether a section opens a sub-menu of its own pages: when it lists two or more. */
export const hasSubMenu = (it?: Item) => (it?.children?.length ?? 0) > 1;

/** The registries one can push to, each opening how; then those to come. */
const pushes = (web: string, p: S["ProjectDetail"]): MenuItem[] => [
  ...(p.registry
    ? [
        { label: t("menu.containers"), icon: <DockerIcon size={15} />, to: `${registryLink(web, "containers")}/new` },
        { label: t("menu.helm"), icon: <ShipWheel size={15} />, to: `${registryLink(web, "helm")}/new` },
      ]
    : []),
  ...(p.packages ? [{ label: t("menu.python"), icon: <PythonIcon size={15} />, to: `${registryLink(web, "python")}/new` }] : []),
  "separator",
  { label: "Cargo", icon: <RustIcon size={15} />, soon: t("push.soon") }, // not words: its own name
  { label: "npm", icon: <NpmIcon size={15} />, soon: t("push.soon") }, // not words: its own name
  { label: t("push.files"), icon: <Files size={15} />, soon: t("push.soon") },
];

/** A project's pages, as its sidebar lists them. */
export function projectItems(p: S["ProjectDetail"], ref: string, mrCount?: number, issueCount?: number): Item[] {
  const web = `/${p.full_path}`;
  const esc = p.full_path.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const sec = (s: string) => new RegExp(`^/${esc}/-/(${s})(/|$)`);
  // a list alone, without what one opens from it; `too`: what it shows at an address under its own (a
  // window over it, a tab)
  const list = (s: string, too?: string) => new RegExp(`^/${esc}/-/${s}${too ? `(/(${too}))?` : ""}/?$`);
  // a file written, added or deleted alone (Edit.tsx) is one of Files' pages too
  const files = new RegExp(`^/${esc}/-/(tree|blob|blame|raw|edit|new|delete)(/|$)`);
  const code = new RegExp(`${files.source}|${sec("smart_view|commits?|branches|tags|compare|ide").source}`);
  // the web IDE commits: for those who can change the repository (not a pull mirror)
  const ide = p.can_write_repository ? [{ to: refLink(web, "ide", ref), ...named("web_ide"), match: sec("ide"), words: "editor edit files" }] : [];
  const schedules = p.can_push ? [{ to: `${web}/-/pipeline_schedules`, ...named("schedules"), icon: <CalendarClock size={16} />, match: sec("pipeline_schedules") }] : [];
  const developer = seesFindings(p);
  // a Guest's: what they may read without the code (READ_WITHOUT_CODE)
  const readsCode = p.can_read_code;
  const ifCode = <T,>(xs: T[]) => (readsCode ? xs : []);
  // the audit log is for Maintainers and above, with the findings
  const audit = p.can_admin ? [{ to: `${web}/-/audit`, ...named("audit_log"), icon: <ScrollText size={16} />, match: sec("audit") }] : [];
  const security = developer
    ? [
        {
          to: `${web}/-/security`,
          ...named("security"),
          icon: <ShieldAlert size={16} />,
          match: sec("security|audit"),
          children: [{ to: `${web}/-/security`, ...named("findings"), icon: <ShieldAlert size={16} />, match: sec("security"), words: "vulnerabilities" }, ...audit],
        },
      ]
    : [];
  const registries = [
    ...(p.registry
      ? [
        { held: p.registry_parts.includes("containers"), to: registryLink(web, "containers"), ...named("containers"), icon: <DockerIcon size={16} />, match: sec("container_registry"), page: list("container_registry", "new"), group: t("menu.registries"), words: "container registry docker oci images" },
        { held: p.registry_parts.includes("helm"), to: registryLink(web, "helm"), ...named("helm"), icon: <ShipWheel size={16} />, match: sec("helm_charts"), page: list("helm_charts", "new"), group: t("menu.registries"), words: "helm registry charts kubernetes" },
        ]
      : []),
    ...(p.packages
      ? [{ held: p.package_formats.includes("pypi"), to: registryLink(web, "python"), ...named("python"), icon: <PythonIcon size={16} />, match: sec("python_packages"), page: list("python_packages", "new"), group: t("menu.registries"), words: "python pypi packages registry wheels pip uv" }]
      : []),
  ];
  return [
    // the project's own address: what it is, how it is doing, what waits for you
    { to: web, ...named("overview"), icon: <LayoutDashboard size={16} />, match: new RegExp(`^/${esc}/?$`), words: "home summary readme about dashboard", short: t("bar.overview") },
    ...ifCode([{
      to: filesLink(web, ref),
      ...named("code"),
      icon: <Code2 size={16} />,
      match: code,
      children: [
        { to: filesLink(web, ref), ...named("files"), icon: <FolderOpen size={16} />, match: files, page: sec("tree"), words: "repository tree" },
        // a map of the code: with the ways to read it
        { to: `${web}/-/smart_view`, ...named("smart_view"), icon: <Boxes size={16} />, match: sec("smart_view"), words: "map blocks architecture dependencies people owners experts" },
        { to: refLink(web, "commits", ref), ...named("commits"), icon: <GitCommitHorizontal size={16} />, match: sec("commits?|compare"), page: sec("commits"), words: "history" },
        { to: `${web}/-/branches`, ...named("branches"), icon: <GitBranch size={16} />, match: sec("branches") },
        { to: `${web}/-/tags`, ...named("tags"), icon: <Tag size={16} />, match: sec("tags") },
      ],
      // opened from what they serve: Compare from a branch, a release or the commits; the web
      // IDE from Clone and from a file's header
      unlisted: [{ to: `${web}/-/compare`, ...named("compare"), match: sec("compare"), words: "diff" }, ...ide],
    }]),
    // milestones and labels gather merge requests too, but are planned with the issues
    {
      to: `${web}/-/issues`,
      ...named("issues"),
      icon: <CircleDot size={16} />,
      count: issueCount,
      match: sec("issues|milestones|labels"),
      children: [
        { to: `${web}/-/issues`, ...named("issues"), icon: <CircleDot size={16} />, match: sec("issues"), page: list("issues") },
        { to: `${web}/-/milestones`, ...named("milestones"), icon: <Milestone size={16} />, match: sec("milestones"), page: list("milestones"), words: "plan" },
        { to: `${web}/-/labels`, ...named("labels"), icon: <Tags size={16} />, match: sec("labels") },
      ],
    },
    ...ifCode([
      { to: `${web}/-/merge_requests`, ...named("merge_requests"), short: t("bar.merge_requests"), icon: <GitMerge size={16} />, count: mrCount, match: sec("merge_requests"), words: "mr pr pull" },
      {
      to: `${web}/-/pipelines`,
      ...named("pipelines"),
      icon: <Workflow size={16} />,
      match: sec("pipelines|jobs|pipeline_schedules"),
      words: "ci jobs builds",
      children: [{ to: `${web}/-/pipelines`, ...named("pipelines"), icon: <Workflow size={16} />, match: sec("pipelines|jobs"), page: list("pipelines", "new") }, ...schedules],
      },
    ]),
    // what the project ships, and where: its releases, its environments, what its registry holds;
    // without the code, its releases alone
    readsCode
      ? {
          to: `${web}/-/releases`,
          ...named("deploy"),
          icon: <Rocket size={16} />,
          match: sec("releases|container_registry|helm_charts|python_packages|environments"),
          children: [
            { to: `${web}/-/releases`, ...named("releases"), icon: <Rocket size={16} />, match: sec("releases"), page: list("releases") },
            { to: `${web}/-/environments`, ...named("environments"), icon: <Globe size={16} />, match: sec("environments"), page: list("environments", "stopped") },
            ...registries.filter((r) => r.held),
          ],
          // each comes in the menu with its first push: until then, from the "+" and Ctrl+K
          unlisted: registries.filter((r) => !r.held),
          adds: (p.registry || p.packages) && p.can_push && !p.archived ? { group: t("menu.registries"), label: t("push.title"), items: pushes(web, p) } : undefined,
        }
      : { to: `${web}/-/releases`, ...named("releases"), icon: <Rocket size={16} />, match: sec("releases") },
    ...security,
    // looked at now and then, at the bottom with Members and Settings (after every section, so
    // the More sheet on a phone draws its rule once); its pages are tabs on the page itself
    ...ifCode([
      {
        to: `${web}/-/analytics`,
        ...named("analytics"),
        icon: <ChartColumn size={16} />,
        match: sec("analytics"),
        words: "insights metrics statistics stats health ci coverage pipelines contributors",
        bottom: true,
      },
    ]),
    { to: `${web}/-/members`, ...named("members"), icon: <Users size={16} />, match: sec("members"), words: "people team", bottom: true },
    ...(p.can_admin
      ? [
          {
            to: `${web}/-/settings`,
            ...named("settings"),
            icon: <Settings size={16} />,
            match: sec("settings"),
            bottom: true,
            children: settingsItems(p),
            listed: true,
          },
        ]
      : // archived, its Owner keeps the general page (rename, move, delete, unarchive)
        p.archived && p.can_own
        ? [{ to: `${web}/-/settings`, ...named("settings"), icon: <Settings size={16} />, match: sec("settings"), bottom: true }]
        : []),
  ];
}

/** The same pages for the palette: one per section (`top`), and every one (`all`), a
 *  child named after its section ("Settings › Webhooks"); a child named like its
 *  section is the section itself. */
export function projectPages(p: S["ProjectDetail"], ref: string): { top: Item[]; all: Item[] } {
  const { top, all } = palettePages(projectItems(p, ref));
  // each section of the settings, straight to it ("Settings › Deploy keys")
  if (p.can_admin) {
    const web = `/${p.full_path}`;
    for (const sec of SETTINGS_SECTIONS) {
      if (sec.own && !p.can_own) continue;
      all.push({ to: `${web}/-/settings${sec.slug ? `/${sec.slug}` : ""}#${sec.id}`, label: `${t("menu.settings")} › ${sec.label}`, name: `${en.menu.settings} › ${sec.name}`, icon: <Settings size={16} />, words: sec.words });
    }
  }
  return { top, all };
}

/** Entries for the palette: each of `items` (`top`), and every page (`all`), a child named
 *  after its entry ("Settings › Webhooks"); a child named like its entry is the entry itself. */
function palettePages(items: Item[]): { top: Item[]; all: Item[] } {
  const top: Item[] = [];
  const all: Item[] = [];
  for (const it of items) {
    top.push(it);
    const kids = [...(it.children ?? []), ...(it.unlisted ?? [])].filter((c) => nameOf(c) !== nameOf(it));
    // "Pipelines" stays itself next to "Pipelines › Schedules"
    if (!kids.length || it.children?.some((c) => nameOf(c) === nameOf(it))) all.push(it);
    for (const c of kids) all.push({ ...c, label: `${it.label} › ${c.label}`, icon: it.icon });
  }
  return { top, all };
}

/** A group's pages, as its sidebar lists them: its settings are pages of their own, a menu
 *  one level deeper, as a project's. */
export function groupItems(g: S["GroupDetail"]): Item[] {
  const web = `/${g.full_path}`;
  const esc = g.full_path.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  return [
    { to: web, ...named(g.kind === "user" ? "projects" : "overview"), icon: <Boxes size={16} />, end: true },
    ...(g.kind === "group"
      ? [
          {
            to: `${web}/-/analytics`,
            ...named("analytics"),
            icon: <ChartColumn size={16} />,
            match: new RegExp(`^${web.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}/-/analytics(/|$)`),
            words: "insights metrics statistics stats health ci",
          },
        ]
      : []),
    ...(g.kind === "group" ? [{ to: `${web}/-/members`, ...named("members"), icon: <Users size={16} />, words: "people team" }] : []),
    ...(g.can_admin
      ? [
          {
            to: `${web}/-/settings`,
            ...named("settings"),
            icon: <Settings size={16} />,
            match: new RegExp(`^/${esc}/-/settings(/|$)`),
            children: groupSettingsItems(g),
            listed: true,
          },
        ]
      : []),
  ];
}

/** A group's pages for the palette, as a project's (`projectPages`): its settings' pages, and
 *  each of their sections, straight to it ("Settings › Webhooks"). */
export function groupPages(g: S["GroupDetail"]): { top: Item[]; all: Item[] } {
  const { top, all } = palettePages(groupItems(g));
  if (g.can_admin) {
    const web = `/${g.full_path}`;
    for (const sec of groupSettingsSections(g)) {
      all.push({ to: `${web}/-/settings${sec.slug ? `/${sec.slug}` : ""}#${sec.id}`, label: `${t("menu.settings")} › ${sec.label}`, name: `${en.menu.settings} › ${sec.name}`, icon: <Settings size={16} />, words: sec.words });
    }
  }
  return { top, all };
}

// a page without an icon would leave a blank row on the folded rail: the type wants each
const ADMIN_ICONS: Record<AdminPath, ReactNode> = {
  "": <Gauge size={16} />,
  users: <Users size={16} />,
  projects: <FolderGit2 size={16} />,
  storage: <HardDrive size={16} />,
  runners: <Server size={16} />,
  actions: <Blocks size={16} />,
  jobs: <ListChecks size={16} />,
  health: <HeartPulse size={16} />,
  backups: <DatabaseBackup size={16} />,
  settings: <Settings size={16} />,
  "dependency-updates": <RefreshCw size={16} />,
  "security-scanning": <ShieldCheck size={16} />,
  "ai-review": <Sparkles size={16} />,
  "smart-view": <Boxes size={16} />,
  "secret-storage": <Vault size={16} />,
  audit: <ScrollText size={16} />,
};

const PROFILE_ICONS: Record<ProfilePath, ReactNode> = {
  "": <User size={16} />,
  keys: <KeyRound size={16} />,
  gpg_keys: <FileKey size={16} />,
  tokens: <Ticket size={16} />,
  assistants: <Bot size={16} />,
  security: <LockKeyhole size={16} />,
  sessions: <MonitorSmartphone size={16} />,
  notifications: <Bell size={16} />,
  appearance: <Palette size={16} />,
};

/** Other names of the admin area's and your settings' pages, for the palette. */
const AREA_WORDS: Record<string, string> = {
  "/admin/dependency-updates": "renovate",
  "/admin/secret-storage": "openbao vault secrets keys signing",
  "/admin/security-scanning": "sast",
  "/admin/actions": "marketplace github functions uses",
  "/admin/audit": "events",
  "/profile/profile": "name picture",
  "/profile/tokens": "personal api",
  "/profile/assistants": "mcp ai agents claude codex copilot llm connected",
  "/profile/security": "two-factor passkeys security keys webauthn",
  "/profile/sessions": "devices browsers sign out signed in",
  "/profile/notifications": "email",
};

/** An area's pages as entries: `base` is its path ("/admin"), each page's under it, the first one's `first`
 *  (also at the area's own address, where the menu stands beside it, as a project's General); `says`: in the
 *  language chosen. */
function areaItems<P extends { path: string; label: string }>(base: string, first: string, pages: readonly P[], icons: Record<P["path"], ReactNode>, says: (page: P) => Pick<Item, "label" | "group">): Item[] {
  return pages.map((page) => {
    const path: P["path"] = page.path;
    const to = `${base}/${path || first}`;
    return { to, name: page.label, ...says(page), icon: icons[path], match: path ? new RegExp(`^${base}/${path}(/|$)`) : new RegExp(`^${base}(/${first})?/?$`), words: AREA_WORDS[to] };
  });
}

/** The admin area's pages, each under its heading. */
export const adminItems = () =>
  areaItems("/admin", ADMIN_FIRST, ADMIN_PAGES, ADMIN_ICONS, (page) => ({
    label: t(`admin.${page.path || "overview"}`),
    group: "group" in page ? t(`admin_groups.${page.group}`) : undefined,
  }));

/** Your settings' pages. */
export const profileItems = () => areaItems("/profile", PROFILE_FIRST, PROFILE_PAGES, PROFILE_ICONS, (page) => ({ label: t(`profile.${page.path || "profile"}`) }));

/** The admin area and your settings, each as one entry with its pages, as a project's Settings. */
export const areaItem = (area: Area): Item =>
  area === "admin"
    ? { to: "/admin", ...named("admin_area"), match: /^\/admin(\/|$)/, children: adminItems(), listed: true }
    : { to: "/profile", name: en.your_settings, label: t("your_settings"), match: /^\/profile(\/|$)/, children: profileItems(), listed: true };

/** The main pages, as a phone's bar has them: the projects, your organizations and what others share, one
 *  entry of the menu whose page has the three as tabs, are one each there. */
export const mainItems = (user: { is_admin?: boolean | null }): Item[] => [
  { to: "/", ...named("home"), icon: <Home size={16} />, end: true },
  { to: "/dashboard/projects", ...named("projects"), icon: <FolderGit2 size={16} /> },
  { to: "/dashboard/groups", ...named("organizations"), icon: <Users size={16} /> },
  { to: "/explore", ...named("explore"), icon: <Compass size={16} /> },
  ...(user.is_admin ? [{ to: "/admin", ...named("admin_area"), short: t("area.admin_short"), icon: <Shield size={16} />, match: /^\/admin(\/|$)/ }] : []),
];

/** The pages that are no project's or group's, for the palette: the main menu's, your
 *  settings' and (for administrators) the admin area's. */
export function globalPages(user: { username: string; is_admin?: boolean | null }): Item[] {
  return [
    { to: "/", ...named("home"), icon: <Home size={16} />, words: "work to-dos todos reviews" },
    { to: "/dashboard/projects", ...named("projects"), icon: <FolderGit2 size={16} /> },
    { to: "/dashboard/groups", ...named("organizations"), icon: <Users size={16} />, words: "groups" },
    { to: "/explore", ...named("explore"), icon: <Compass size={16} /> },
    { to: `/${user.username}`, name: en.your_profile, label: t("your_profile"), icon: <User size={16} /> },
    ...profileItems().map((it) => ({ ...it, label: `${t("your_settings")} › ${it.label}` })),
    ...(user.is_admin ? adminItems().map((it, i) => (i === 0 ? { ...it, to: "/admin", ...named("admin_area") } : { ...it, label: `${t("menu.admin_area")} › ${it.label}` })) : []),
  ];
}

/** What the "+" menu makes: first what goes in the page's project or group (`here`),
 *  then what goes anywhere. */
export function newItems(nav: Nav): (Item & { here?: boolean })[] {
  const out: (Item & { here?: boolean })[] = [];
  if (nav.kind === "project") {
    const web = `/${nav.project.full_path}/-`;
    out.push({ to: `${web}/issues/new`, ...namedNew("issue"), icon: <Plus size={16} />, here: true });
    if (nav.project.can_push) out.push({ to: `${web}/merge_requests/new`, ...namedNew("merge_request"), icon: <Plus size={16} />, here: true, words: "mr pr pull" });
  }
  if (nav.kind === "group" && nav.group.can_create_project)
    out.push({ to: `/new/project?namespace=${encodeURIComponent(nav.group.full_path)}`, ...namedNew("project_here"), icon: <Plus size={16} />, here: true });
  if (nav.kind === "group" && nav.group.can_create_subgroup) out.push({ to: `/new/group?parent=${nav.group.id}`, ...namedNew("subgroup"), icon: <Plus size={16} />, here: true });
  out.push(
    { to: "/new/project", ...namedNew("project"), icon: <Plus size={16} />, words: "create repository" },
    { to: "/new/group", ...namedNew("organization"), icon: <Plus size={16} />, words: "create group" },
    { to: "/import", ...namedNew("import"), icon: <Import size={16} />, words: "migrate gitlab github" },
  );
  return out;
}
