import i18next from "i18next";
import "../../i18n";
import en from "../../locales/en/nav.json";

// in the language chosen as they are read: what shows them renders again when it changes (useTranslation)
const t = i18next.getFixedT(null, "nav");

/**
 * The pages of a project's settings, in sidebar order: `settings` (general, no slug)
 * and `settings/<slug>`. The sidebar, the breadcrumbs and the routing all read this;
 * `Settings.tsx` maps each slug to its page. `label`: its English name, which the menu says in
 * the language chosen (shell/navItems.tsx).
 */
export const SETTINGS_PAGES = [
  { slug: "", label: en.settings.general },
  { slug: "repository", label: en.settings.repository },
  { slug: "merge_requests", label: en.settings.merge_requests },
  { slug: "ci_cd", label: en.settings.ci_cd },
  { slug: "automation", label: en.settings.automation },
  { slug: "machine_access", label: en.settings.machine_access },
  { slug: "integrations", label: en.settings.integrations },
] as const;

export type SettingsSlug = (typeof SETTINGS_PAGES)[number]["slug"];

/**
 * What General is called in its own address, `settings/general`. `settings` alone is General too where the
 * menu stands beside it, a project's or a group's; on a phone, the list of all the pages (shell/Phone.tsx).
 */
const GENERAL = "general";

/** A settings page's own address, after the project's or the group's `/-/`. */
export const settingsPath = (slug: SettingsSlug | GroupSettingsSlug) => `settings/${slug || GENERAL}`;

const slugOf = (at: string) => (at === GENERAL ? "" : at);

/** The settings page at `settings/<at>` (`""`: `settings` alone), if there is one. */
export function settingsPage(at: string) {
  return SETTINGS_PAGES.find((s) => s.slug === slugOf(at));
}

/** The same of a group's. */
export function groupSettingsPage(g: { is_org: boolean; kind: string }, at: string) {
  return groupSettingsPages(g).find((s) => s.slug === slugOf(at));
}

/** The title of a settings page (a project's or a group's), in the language chosen. */
export const settingsTitle = (slug: SettingsSlug | GroupSettingsSlug) => t(`settings_sections.titles.${slug || "general"}`);

/** The page a settings page's title names, as the menu says it: "CI/CD settings" is CI/CD. */
export function settingsTitled(title: string): string | undefined {
  const page = [...SETTINGS_PAGES, ...GROUP_SETTINGS_PAGES].find((s) => settingsTitle(s.slug).toLowerCase() === title.toLowerCase());
  return page && t(`settings.${page.slug || "general"}`);
}

type Dashed<K extends string> = K extends `${infer A}_${infer B}` ? `${A}-${Dashed<B>}` : K;
/** The anchors a section may have: those named in the catalog, `-` for `_`. */
type SectionId = Dashed<Exclude<keyof typeof en.settings_sections, "titles">>;

/** The same sections, each with its two names, as a menu entry's (shell/navItems.tsx): in English
 *  (`name`), and in the language chosen as it is read (`label`). */
const named = <X extends { id: SectionId }>(sections: X[]) =>
  sections.map((s) => {
    const key = s.id.replaceAll("-", "_") as "general";
    return {
      ...s,
      name: en.settings_sections[key],
      get label() {
        return t(`settings_sections.${key}`);
      },
    };
  });

/**
 * Every section of the settings pages, by page: its anchor (`settings/<slug>#<id>`, the id its
 * section carries), its name (`label`) and the words it is found by in the Ctrl+K palette. `own`: for the
 * project's Owners only.
 */
export const SETTINGS_SECTIONS = named<{ slug: SettingsSlug; id: SectionId; words?: string; own?: true }>([
  { slug: "", id: "picture", words: "avatar image logo" },
  { slug: "", id: "general", words: "description default branch private public internal" },
  { slug: "", id: "storage", words: "quota size disk usage" },
  { slug: "", id: "path", words: "rename move transfer address url", own: true },
  { slug: "", id: "danger-zone", words: "archive unarchive delete remove", own: true },
  { slug: "repository", id: "protected-branches", words: "protect push force" },
  { slug: "repository", id: "protected-tags", words: "protect release" },
  { slug: "repository", id: "immutable-releases", words: "release lock freeze tag assets supply chain" },
  { slug: "repository", id: "push-rules", words: "commit messages regex secrets signed signatures file size" },
  { slug: "repository", id: "locked-files", words: "lfs lock" },
  { slug: "repository", id: "mirroring", words: "mirrors push pull sync github gitlab" },
  { slug: "merge_requests", id: "merge-checks", words: "pipeline must succeed merge trains security findings" },
  { slug: "merge_requests", id: "approvals", words: "approvals approve" },
  { slug: "ci_cd", id: "pipelines", words: "cancel older redundant pipelines" },
  { slug: "ci_cd", id: "runners", words: "shared runners" },
  { slug: "ci_cd", id: "variables", words: "variables secrets environment" },
  { slug: "ci_cd", id: "protected-environments", words: "deploy production" },
  { slug: "ci_cd", id: "pages", words: "static site website" },
  { slug: "ci_cd", id: "pipeline-badge", words: "badge readme status svg" },
  { slug: "ci_cd", id: "coverage-badge", words: "badge readme coverage svg" },
  { slug: "ci_cd", id: "job-token-access", words: "ci_job_token allowlist" },
  { slug: "automation", id: "security-scanning", words: "sast secrets dependencies sbom trivy semgrep" },
  { slug: "automation", id: "dependency-updates", words: "renovate registries" },
  { slug: "automation", id: "ai-review", words: "model llm" },
  { slug: "automation", id: "bot", words: "commands quick actions slash label assign merge reviewers" },
  { slug: "automation", id: "smart-view", words: "map blocks" },
  { slug: "integrations", id: "webhooks", words: "hooks slack discord teams matrix mattermost" },
  { slug: "integrations", id: "prometheus-metrics", words: "metrics prometheus grafana analytics monitoring" },
]);

/**
 * The pages of a group's settings, as a project's: `settings` (general) and `settings/<slug>`.
 * `org`: an organization's only (a top-level group); `group`: not a user's namespace's. The
 * sidebar, the breadcrumbs and the routing all read this; `pages/Group.tsx` maps each slug to
 * its page.
 */
export const GROUP_SETTINGS_PAGES = [
  { slug: "", label: en.settings.general },
  { slug: "organization", label: en.settings.organization, org: true },
  { slug: "ci_cd", label: en.settings.ci_cd, group: true },
  { slug: "automation", label: en.settings.automation },
  { slug: "machine_access", label: en.settings.machine_access },
  { slug: "integrations", label: en.settings.integrations },
] as const;

export type GroupSettingsSlug = (typeof GROUP_SETTINGS_PAGES)[number]["slug"];

/** The settings pages a group has: Organization for an organization, CI/CD for a group (not a user's namespace). */
export function groupSettingsPages(g: { is_org: boolean; kind: string }) {
  return GROUP_SETTINGS_PAGES.filter((s) => (!("org" in s) || g.is_org) && (!("group" in s) || g.kind === "group"));
}

/**
 * Every section of a group's settings pages, by page, as `SETTINGS_SECTIONS`: for the Ctrl+K
 * palette, and for an old link to the single page it was (`settings#<id>`), which leads to the
 * page that holds it now.
 */
export const GROUP_SETTINGS_SECTIONS = named<{ slug: GroupSettingsSlug; id: SectionId; words?: string }>([
  { slug: "", id: "picture", words: "avatar image logo" },
  { slug: "", id: "general", words: "description private public internal" },
  { slug: "", id: "path", words: "rename move transfer address url parent organization" },
  { slug: "", id: "danger-zone", words: "delete remove" },
  { slug: "organization", id: "policy", words: "two-factor 2fa maximum visibility create projects subgroups" },
  { slug: "organization", id: "storage", words: "quota size disk usage" },
  { slug: "ci_cd", id: "runners", words: "group runners" },
  { slug: "ci_cd", id: "variables", words: "variables secrets environment" },
  { slug: "automation", id: "dependency-updates", words: "renovate" },
  { slug: "automation", id: "security-scanning", words: "sast secrets dependencies sbom trivy semgrep" },
  { slug: "integrations", id: "webhooks", words: "hooks slack discord teams matrix mattermost" },
]);

/** The sections of the settings pages this group has. */
export function groupSettingsSections(g: { is_org: boolean; kind: string }) {
  const pages = new Set<string>(groupSettingsPages(g).map((s) => s.slug));
  return GROUP_SETTINGS_SECTIONS.filter((s) => pages.has(s.slug));
}

/** Sections that are no more, and the page that holds what they did. */
const RETIRED: Record<string, "machine_access"> = { "#deploy-keys": "machine_access", "#deploy-tokens": "machine_access", "#access-tokens": "machine_access" };

/** Where an old link to a section leads (`<page>#<id>`) once it moved to another page, or went: the
 *  part after `settings/`. None: it is on this page, or nowhere. */
export function movedTo(sections: readonly { slug: string; id: string }[], page: string, hash: string): string | undefined {
  const at = sections.filter((s) => `#${s.id}` === hash);
  if (at.some((s) => s.slug === page)) return undefined;
  if (at[0]) return at[0].slug + hash;
  return Object.hasOwn(RETIRED, hash) && RETIRED[hash] !== page ? RETIRED[hash] : undefined;
}
