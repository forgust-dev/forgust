/** The administrator's pages, in the order the sidebar lists them under "Admin area",
 *  under a heading each (`group`) but the first two; each one takes its title from here.
 *  `path` is under /admin ("" is the overview). */
export const ADMIN_PAGES = [
  { path: "", label: "Overview" },
  { path: "health", label: "Health" },
  { path: "users", label: "Users", group: "Accounts and projects" },
  { path: "projects", label: "Projects", group: "Accounts and projects" },
  { path: "storage", label: "Storage", group: "Accounts and projects" },
  { path: "runners", label: "Runners", group: "Automation" },
  { path: "dependency-updates", label: "Dependency updates", group: "Automation" },
  { path: "security-scanning", label: "Security scanning", group: "Automation" },
  { path: "ai-review", label: "AI review", group: "Automation" },
  { path: "smart-view", label: "Smart View", group: "Automation" },
  { path: "settings", label: "Settings", group: "Instance" },
  { path: "secret-storage", label: "Secret storage", group: "Instance" },
  { path: "jobs", label: "Jobs", group: "Instance" },
  { path: "backups", label: "Backups", group: "Instance" },
  { path: "audit", label: "Audit log", group: "Instance" },
] as const satisfies readonly { path: string; label: string; group?: string }[];

/** A page's `path`: each has its icon in the sidebar (Shell). */
export type AdminPath = (typeof ADMIN_PAGES)[number]["path"];

/** The page of /admin/… a path is on (the overview for /admin itself). */
export function adminPage(pathname: string) {
  const rest = pathname.replace(/^\/admin\/?/, "").split("/")[0];
  return ADMIN_PAGES.find((p) => p.path === rest);
}
