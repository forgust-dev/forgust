import i18next from "i18next";
import en from "../locales/en/nav.json";

/** The administrator's pages, in the order the sidebar lists them under "Admin area",
 *  under a heading each (`group`: its key, `nav:admin_groups`) but the first two; each one takes its title from here
 *  (`label` is its name in English, `nav:admin` what is shown).
 *  `path` is under /admin ("" is the overview). */
const PAGES = [
  { path: "" },
  { path: "health" },
  { path: "users", group: "accounts" },
  { path: "projects", group: "accounts" },
  { path: "storage", group: "accounts" },
  { path: "runners", group: "automation" },
  { path: "actions", group: "automation" },
  { path: "dependency-updates", group: "automation" },
  { path: "security-scanning", group: "automation" },
  { path: "ai-review", group: "automation" },
  { path: "smart-view", group: "automation" },
  { path: "settings", group: "instance" },
  { path: "secret-storage", group: "instance" },
  { path: "jobs", group: "instance" },
  { path: "backups", group: "instance" },
  { path: "audit", group: "instance" },
] as const satisfies readonly { path: string; group?: string }[];

export const ADMIN_PAGES = PAGES.map((page) => ({ ...page, label: en.admin[page.path || "overview"] }));

/** What the overview is called in its own address, `/admin/overview`: `/admin` alone is it too where the menu
 *  stands beside it; on a phone, the list of all the pages (shell/Phone.tsx). */
export const ADMIN_FIRST = "overview";

/** A page's `path`: each has its icon in the sidebar (Shell). */
export type AdminPath = (typeof ADMIN_PAGES)[number]["path"];

/** The page of /admin/… a path is on (the overview for /admin itself). */
export function adminPage(pathname: string) {
  const rest = pathname.replace(/^\/admin\/?/, "").split("/")[0];
  return ADMIN_PAGES.find((p) => p.path === (rest === ADMIN_FIRST ? "" : rest));
}

/** What that page is called, in the language chosen: what shows it renders again as it changes (useTranslation). */
export function adminTitle(pathname: string) {
  const t = i18next.getFixedT(null, "nav");
  const page = adminPage(pathname);
  return page ? t(`admin.${page.path || "overview"}`) : t("admin_sections.unknown");
}
