import type { ReactNode } from "react";
import {
  Bell,
  Boxes,
  Building2,
  CalendarClock,
  ChartColumn,
  CircleDot,
  Code2,
  Compass,
  DatabaseBackup,
  FileKey,
  FolderGit2,
  FolderOpen,
  GitBranch,
  GitCommitHorizontal,
  Globe,
  Container,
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
  ShieldAlert,
  ShieldCheck,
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
import { refLink, type S, filesLink } from "../api/client";
import type { PrefetchTarget } from "../prefetch";
import type { Nav } from "./nav";
import { SETTINGS_PAGES, SETTINGS_SECTIONS, groupSettingsPages, groupSettingsSections, type GroupSettingsSlug, type SettingsSlug } from "../pages/project/settingsPages";
import { ADMIN_PAGES, type AdminPath } from "../pages/adminPages";
import { PROFILE_PAGES, type ProfilePath } from "../pages/profilePages";

/** A nav entry. `children`: its section's own pages, the sub-menu the sidebar slides to while
 *  the page is in it (Sidebar); `unlisted`: pages of its section the sub-menu leaves to the
 *  pages leading to them, which the palette lists with its children. `title`: the entry's tip,
 *  folded or not (a project's full path); `prefetch`: what it opens; `words`: other names the
 *  palette finds it by. */
export type Item = {
  to: string;
  label: string;
  icon?: ReactNode;
  end?: boolean;
  count?: number;
  match?: RegExp;
  children?: Item[];
  unlisted?: Item[];
  title?: string;
  /** the group a project is in, said in grey after its name where the list has another of
   *  the same name (`sayOwners`) */
  owner?: string;
  prefetch?: PrefetchTarget;
  words?: string;
  /** the heading it sits under in the menu (the admin area's) */
  group?: string;
  /** the project's own management (Members, Settings): under the other sections, at the
   *  bottom of the menu, and after a rule in More's sheet; listed last all the same */
  bottom?: boolean;
  /** the project's home (its Overview): first in the menu and in the palette; the phone's bar
   *  keeps to the sections, ☰ has it */
  home?: boolean;
};

/** What each settings page holds, for the palette ("webhooks" finds Integrations). */
const SETTINGS_WORDS: Partial<Record<SettingsSlug, string>> = {
  "": "rename archive delete visibility picture",
  repository: "protected branches tags push rules deploy keys tokens locked lfs",
  merge_requests: "approvals merge checks pipeline must succeed merge trains",
  ci_cd: "runners variables environments pages job token",
  automation: "security scanning dependency updates renovate ai review",
  integrations: "webhooks access tokens",
};

/** Each settings page's icon: a sub-menu's entries have one each, for the folded rail. */
const SETTINGS_ICONS: Record<SettingsSlug, ReactNode> = {
  "": <Settings size={16} />,
  repository: <FolderGit2 size={16} />,
  merge_requests: <GitMerge size={16} />,
  ci_cd: <Workflow size={16} />,
  automation: <Sparkles size={16} />,
  integrations: <Webhook size={16} />,
};

/** What each of a group's settings pages holds, for the palette, as a project's. */
const GROUP_SETTINGS_WORDS: Record<GroupSettingsSlug, string> = {
  "": "rename move delete visibility picture",
  organization: "policy two-factor storage quota",
  ci_cd: "runners variables",
  automation: "security scanning dependency updates renovate",
  integrations: "webhooks access tokens deploy tokens",
};

/** Each of a group's settings pages' icon, as a project's. */
const GROUP_SETTINGS_ICONS: Record<GroupSettingsSlug, ReactNode> = {
  "": <Settings size={16} />,
  organization: <Building2 size={16} />,
  ci_cd: <Workflow size={16} />,
  automation: <Sparkles size={16} />,
  integrations: <Webhook size={16} />,
};

/** Findings are for Developers and above: the Security entry, the Overview's triage. */
export const seesFindings = (p: S["ProjectDetail"]) => p.can_push || p.can_admin || ["developer", "maintainer", "owner"].includes(p.access_level);

/** The sections (a project's address's first segment) a reader without its code may open: the
 *  rest are its code's, CI's and what is built from them. The menu leaves the others out, and
 *  the project's page says why at their address (pages/project/Project.tsx). */
export const READ_WITHOUT_CODE = ["", "members", "issues", "labels", "milestones", "releases"];

/** Whether a section opens a sub-menu of its own pages: when it lists two or more. */
export const hasSubMenu = (it?: Item) => (it?.children?.length ?? 0) > 1;

/** A project's pages, as its sidebar lists them. */
export function projectItems(p: S["ProjectDetail"], ref: string, mrCount?: number, issueCount?: number): Item[] {
  const web = `/${p.full_path}`;
  const esc = p.full_path.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const sec = (s: string) => new RegExp(`^/${esc}/-/(${s})(/|$)`);
  // a file written, added or deleted alone (Edit.tsx) is one of Files' pages too
  const files = new RegExp(`^/${esc}/-/(tree|blob|blame|raw|edit|new|delete)(/|$)`);
  const code = new RegExp(`${files.source}|${sec("smart_view|commits?|branches|tags|compare|ide").source}`);
  // the web IDE commits: for those who can change the repository (not a pull mirror)
  const ide = p.can_write_repository ? [{ to: refLink(web, "ide", ref), label: "Web IDE", match: sec("ide"), words: "editor edit files" }] : [];
  const schedules = p.can_push ? [{ to: `${web}/-/pipeline_schedules`, label: "Schedules", icon: <CalendarClock size={16} />, match: sec("pipeline_schedules") }] : [];
  const developer = seesFindings(p);
  // a Guest's: what they may read without the code (READ_WITHOUT_CODE)
  const readsCode = p.can_read_code;
  const ifCode = <T,>(xs: T[]) => (readsCode ? xs : []);
  // the audit log is for Maintainers and above, with the findings
  const audit = p.can_admin ? [{ to: `${web}/-/audit`, label: "Audit log", icon: <ScrollText size={16} />, match: sec("audit") }] : [];
  const security = developer
    ? [
        {
          to: `${web}/-/security`,
          label: "Security",
          icon: <ShieldAlert size={16} />,
          match: sec("security|audit"),
          children: [{ to: `${web}/-/security`, label: "Findings", icon: <ShieldAlert size={16} />, match: sec("security"), words: "vulnerabilities" }, ...audit],
        },
      ]
    : [];
  return [
    // the project's own address: what it is, how it is doing, what waits for you
    { to: web, label: "Overview", icon: <LayoutDashboard size={16} />, match: new RegExp(`^/${esc}/?$`), words: "home summary readme about dashboard", home: true },
    ...ifCode([{
      to: filesLink(web, ref),
      label: "Code",
      icon: <Code2 size={16} />,
      match: code,
      children: [
        { to: filesLink(web, ref), label: "Files", icon: <FolderOpen size={16} />, match: files, words: "repository tree" },
        // a map of the code: with the ways to read it
        { to: `${web}/-/smart_view`, label: "Smart View", icon: <Boxes size={16} />, match: sec("smart_view"), words: "map blocks architecture dependencies people owners experts" },
        { to: refLink(web, "commits", ref), label: "Commits", icon: <GitCommitHorizontal size={16} />, match: sec("commits?"), words: "history" },
        { to: `${web}/-/branches`, label: "Branches", icon: <GitBranch size={16} />, match: sec("branches") },
        { to: `${web}/-/tags`, label: "Tags", icon: <Tag size={16} />, match: sec("tags") },
      ],
      // opened from what they serve: Compare from a branch, a release or the commits; the web
      // IDE from Clone and from a file's header
      unlisted: [{ to: `${web}/-/compare`, label: "Compare", match: sec("compare"), words: "diff" }, ...ide],
    }]),
    // milestones and labels gather merge requests too, but are planned with the issues
    {
      to: `${web}/-/issues`,
      label: "Issues",
      icon: <CircleDot size={16} />,
      count: issueCount,
      match: sec("issues|milestones|labels"),
      children: [
        { to: `${web}/-/issues`, label: "Issues", icon: <CircleDot size={16} />, match: sec("issues") },
        { to: `${web}/-/milestones`, label: "Milestones", icon: <Milestone size={16} />, match: sec("milestones"), words: "plan" },
        { to: `${web}/-/labels`, label: "Labels", icon: <Tags size={16} />, match: sec("labels") },
      ],
    },
    ...ifCode([
      { to: `${web}/-/merge_requests`, label: "Merge requests", icon: <GitMerge size={16} />, count: mrCount, match: sec("merge_requests"), words: "mr pr pull" },
      {
      to: `${web}/-/pipelines`,
      label: "Pipelines",
      icon: <Workflow size={16} />,
      match: sec("pipelines|jobs|pipeline_schedules"),
      words: "ci jobs builds",
      children: [{ to: `${web}/-/pipelines`, label: "Pipelines", icon: <Workflow size={16} />, match: sec("pipelines|jobs") }, ...schedules],
      },
    ]),
    // what the project ships, and where: its releases, its images, its environments; without
    // the code, its releases alone
    readsCode
      ? {
          to: `${web}/-/releases`,
          label: "Deploy",
          icon: <Rocket size={16} />,
          match: sec("releases|container_registry|environments"),
          children: [
            { to: `${web}/-/releases`, label: "Releases", icon: <Rocket size={16} />, match: sec("releases") },
            { to: `${web}/-/container_registry`, label: "Container registry", icon: <Container size={16} />, match: sec("container_registry"), words: "docker images" },
            { to: `${web}/-/environments`, label: "Environments", icon: <Globe size={16} />, match: sec("environments") },
          ],
        }
      : { to: `${web}/-/releases`, label: "Releases", icon: <Rocket size={16} />, match: sec("releases") },
    ...security,
    // looked at now and then, at the bottom with Members and Settings (after every section, so
    // the More sheet on a phone draws its rule once); its pages are tabs on the page itself
    ...ifCode([
      {
        to: `${web}/-/analytics`,
        label: "Analytics",
        icon: <ChartColumn size={16} />,
        match: sec("analytics"),
        words: "insights metrics statistics stats health ci coverage pipelines contributors",
        bottom: true,
      },
    ]),
    { to: `${web}/-/members`, label: "Members", icon: <Users size={16} />, match: sec("members"), words: "people team", bottom: true },
    ...(p.can_admin
      ? [
          {
            to: `${web}/-/settings`,
            label: "Settings",
            icon: <Settings size={16} />,
            match: sec("settings"),
            bottom: true,
            // only the page's own path: deeper ones are not found
            children: SETTINGS_PAGES.map(({ slug, label }) => {
              const path = slug ? `settings/${slug}` : "settings";
              return { to: `${web}/-/${path}`, label, icon: SETTINGS_ICONS[slug], match: new RegExp(`^/${esc}/-/${path}/?$`), words: SETTINGS_WORDS[slug] };
            }),
          },
        ]
      : // archived, its Owner keeps the general page (rename, move, delete, unarchive)
        p.archived && p.can_own
        ? [{ to: `${web}/-/settings`, label: "Settings", icon: <Settings size={16} />, match: sec("settings"), bottom: true }]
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
      all.push({ to: `${web}/-/settings${sec.slug ? `/${sec.slug}` : ""}#${sec.id}`, label: `Settings › ${sec.label}`, icon: <Settings size={16} />, words: sec.words });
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
    const kids = [...(it.children ?? []), ...(it.unlisted ?? [])].filter((c) => c.label !== it.label);
    // "Pipelines" stays itself next to "Pipelines › Schedules"
    if (!kids.length || it.children?.some((c) => c.label === it.label)) all.push(it);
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
    { to: web, label: g.kind === "user" ? "Projects" : "Overview", icon: <Boxes size={16} />, end: true },
    ...(g.kind === "group"
      ? [
          {
            to: `${web}/-/analytics`,
            label: "Analytics",
            icon: <ChartColumn size={16} />,
            match: new RegExp(`^${web.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}/-/analytics(/|$)`),
            words: "insights metrics statistics stats health ci",
          },
        ]
      : []),
    ...(g.kind === "group" ? [{ to: `${web}/-/members`, label: "Members", icon: <Users size={16} />, words: "people team" }] : []),
    ...(g.can_admin
      ? [
          {
            to: `${web}/-/settings`,
            label: "Settings",
            icon: <Settings size={16} />,
            match: new RegExp(`^/${esc}/-/settings(/|$)`),
            // only the page's own path: deeper ones are not found
            children: groupSettingsPages(g).map(({ slug, label }) => {
              const path = slug ? `settings/${slug}` : "settings";
              return { to: `${web}/-/${path}`, label, icon: GROUP_SETTINGS_ICONS[slug], match: new RegExp(`^/${esc}/-/${path}/?$`), words: GROUP_SETTINGS_WORDS[slug] };
            }),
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
      all.push({ to: `${web}/-/settings${sec.slug ? `/${sec.slug}` : ""}#${sec.id}`, label: `Settings › ${sec.label}`, icon: <Settings size={16} />, words: sec.words });
    }
  }
  return { top, all };
}

// a page without an icon would leave a blank row on the folded rail: the type wants each
export const ADMIN_ICONS: Record<AdminPath, ReactNode> = {
  "": <Gauge size={16} />,
  users: <Users size={16} />,
  projects: <FolderGit2 size={16} />,
  storage: <HardDrive size={16} />,
  runners: <Server size={16} />,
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

export const PROFILE_ICONS: Record<ProfilePath, ReactNode> = {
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
  "/admin/audit": "events",
  "/profile": "name picture",
  "/profile/tokens": "personal api",
  "/profile/assistants": "mcp ai agents claude codex copilot llm connected",
  "/profile/security": "two-factor passkeys security keys webauthn",
  "/profile/sessions": "devices browsers sign out signed in",
  "/profile/notifications": "email",
};

/** An area's pages as entries: `base` is its path ("/admin"), each page's under it. */
export function areaItems<P extends string>(base: string, pages: readonly { path: P; label: string; group?: string }[], icons: Record<P, ReactNode>): Item[] {
  return pages.map(({ path, label, group }) => {
    const to = path ? `${base}/${path}` : base;
    return { to, label, icon: icons[path], match: path ? new RegExp(`^${base}/${path}(/|$)`) : new RegExp(`^${base}/?$`), words: AREA_WORDS[to], group };
  });
}

/** The pages that are no project's or group's, for the palette: the main menu's, your
 *  settings' and (for administrators) the admin area's. */
export function globalPages(user: { username: string; is_admin?: boolean | null }): Item[] {
  return [
    { to: "/", label: "Home", icon: <Home size={16} />, words: "work to-dos todos reviews" },
    { to: "/dashboard/projects", label: "Projects", icon: <FolderGit2 size={16} /> },
    { to: "/dashboard/groups", label: "Organizations", icon: <Users size={16} />, words: "groups" },
    { to: "/explore", label: "Explore", icon: <Compass size={16} /> },
    { to: `/${user.username}`, label: "Your profile", icon: <User size={16} /> },
    ...areaItems("/profile", PROFILE_PAGES, PROFILE_ICONS).map((it) => ({ ...it, label: `Your settings › ${it.label}` })),
    ...(user.is_admin ? areaItems("/admin", ADMIN_PAGES, ADMIN_ICONS).map((it) => ({ ...it, label: it.to === "/admin" ? "Admin area" : `Admin area › ${it.label}` })) : []),
  ];
}

/** What the "+" menu makes: first what goes in the page's project or group (`here`),
 *  then what goes anywhere. */
export function newItems(nav: Nav): (Item & { here?: boolean })[] {
  const out: (Item & { here?: boolean })[] = [];
  if (nav.kind === "project") {
    const web = `/${nav.project.full_path}/-`;
    out.push({ to: `${web}/issues/new`, label: "New issue", icon: <Plus size={16} />, here: true });
    if (nav.project.can_push) out.push({ to: `${web}/merge_requests/new`, label: "New merge request", icon: <Plus size={16} />, here: true, words: "mr pr pull" });
  }
  if (nav.kind === "group" && nav.group.can_create_project)
    out.push({ to: `/new/project?namespace=${encodeURIComponent(nav.group.full_path)}`, label: "New project in this group", icon: <Plus size={16} />, here: true });
  if (nav.kind === "group" && nav.group.can_create_subgroup) out.push({ to: `/new/group?parent=${nav.group.id}`, label: "New subgroup", icon: <Plus size={16} />, here: true });
  out.push(
    { to: "/new/project", label: "New project", icon: <Plus size={16} />, words: "create repository" },
    { to: "/new/group", label: "New organization", icon: <Plus size={16} />, words: "create group" },
    { to: "/import", label: "Import projects", icon: <Import size={16} />, words: "migrate gitlab github" },
  );
  return out;
}
