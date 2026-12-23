/** The administrator's pages, in the order the sidebar lists them under "Admin area",
 *  under a heading each (`group`: its key, `nav:admin_groups`) but the first two; each one takes its title from here.
 *  `path` is under /admin ("" is the overview). */
export const ADMIN_PAGES = [
  { path: "", label: "Overview" },
  { path: "health", label: "Health" },
  { path: "users", label: "Users", group: "accounts" },
  { path: "projects", label: "Projects", group: "accounts" },
  { path: "storage", label: "Storage", group: "accounts" },
  { path: "runners", label: "Runners", group: "automation" },
  { path: "dependency-updates", label: "Dependency updates", group: "automation" },
  { path: "security-scanning", label: "Security scanning", group: "automation" },
  { path: "ai-review", label: "AI review", group: "automation" },
  { path: "smart-view", label: "Smart View", group: "automation" },
  { path: "settings", label: "Settings", group: "instance" },
  { path: "secret-storage", label: "Secret storage", group: "instance" },
  { path: "jobs", label: "Jobs", group: "instance" },
  { path: "backups", label: "Backups", group: "instance" },
  { path: "audit", label: "Audit log", group: "instance" },
] as const satisfies readonly { path: string; label: string; group?: string }[];

/** A page's `path`: each has its icon in the sidebar (Shell). */
export type AdminPath = (typeof ADMIN_PAGES)[number]["path"];

/** The page of /admin/… a path is on (the overview for /admin itself). */
export function adminPage(pathname: string) {
  const rest = pathname.replace(/^\/admin\/?/, "").split("/")[0];
  return ADMIN_PAGES.find((p) => p.path === rest);
}
