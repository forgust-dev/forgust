/**
 * The pages of a project's settings, in sidebar order: `settings` (general, no slug)
 * and `settings/<slug>`. The sidebar, the breadcrumbs and the routing all read this;
 * `Settings.tsx` maps each slug to its page.
 */
export const SETTINGS_PAGES = [
  { slug: "", label: "General" },
  { slug: "repository", label: "Repository" },
  { slug: "merge_requests", label: "Merge requests" },
  { slug: "ci_cd", label: "CI/CD" },
  { slug: "automation", label: "Automation" },
  { slug: "integrations", label: "Integrations" },
] as const;

export type SettingsSlug = (typeof SETTINGS_PAGES)[number]["slug"];

/** The settings page at `settings/<slug>` (`""` for the general one), if there is one. */
export function settingsPage(slug: string) {
  return SETTINGS_PAGES.find((s) => s.slug === slug);
}

/**
 * Every section of the settings pages, by page: its anchor (`settings/<slug>#<id>`, the id its
 * section carries), its name and the words it is found by in the Ctrl+K palette. `own`: for the
 * project's Owners only.
 */
export const SETTINGS_SECTIONS: { slug: SettingsSlug; id: string; label: string; words?: string; own?: true }[] = [
  { slug: "", id: "picture", label: "Picture", words: "avatar image logo" },
  { slug: "", id: "general", label: "Name and visibility", words: "description default branch private public internal" },
  { slug: "", id: "storage", label: "Storage", words: "quota size disk usage" },
  { slug: "", id: "path", label: "Path and place", words: "rename move transfer address url", own: true },
  { slug: "", id: "danger-zone", label: "Danger zone", words: "archive unarchive delete remove", own: true },
  { slug: "repository", id: "protected-branches", label: "Protected branches", words: "protect push force" },
  { slug: "repository", id: "protected-tags", label: "Protected tags", words: "protect release" },
  { slug: "repository", id: "push-rules", label: "Push rules", words: "commit messages regex secrets signed signatures file size" },
  { slug: "repository", id: "locked-files", label: "Locked files", words: "lfs lock" },
  // no "ssh": that is your own SSH keys, too often added as a deploy key
  { slug: "repository", id: "deploy-keys", label: "Deploy keys" },
  { slug: "repository", id: "deploy-tokens", label: "Deploy tokens", words: "clone credentials" },
  { slug: "repository", id: "mirroring", label: "Mirroring", words: "mirrors push pull sync github gitlab" },
  { slug: "merge_requests", id: "merge-checks", label: "Merge checks", words: "pipeline must succeed merge trains security findings" },
  { slug: "merge_requests", id: "approvals", label: "Approval rules", words: "approvals approve" },
  { slug: "ci_cd", id: "pipelines", label: "Pipeline configuration", words: "cancel older redundant pipelines" },
  { slug: "ci_cd", id: "runners", label: "Runners", words: "shared runners" },
  { slug: "ci_cd", id: "variables", label: "CI/CD variables", words: "variables secrets environment" },
  { slug: "ci_cd", id: "protected-environments", label: "Protected environments", words: "deploy production" },
  { slug: "ci_cd", id: "pages", label: "Pages", words: "static site website" },
  { slug: "ci_cd", id: "coverage-badge", label: "Coverage badge", words: "badge readme coverage svg" },
  { slug: "ci_cd", id: "job-token-access", label: "Job token access", words: "ci_job_token allowlist" },
  { slug: "automation", id: "security-scanning", label: "Security scanning", words: "sast secrets dependencies sbom trivy semgrep" },
  { slug: "automation", id: "dependency-updates", label: "Dependency updates", words: "renovate registries" },
  { slug: "automation", id: "ai-review", label: "AI review", words: "model llm" },
  { slug: "automation", id: "bot", label: "Forgust bot", words: "commands quick actions slash label assign merge reviewers" },
  { slug: "automation", id: "smart-view", label: "Smart View", words: "map blocks" },
  { slug: "integrations", id: "webhooks", label: "Webhooks", words: "hooks slack discord teams matrix mattermost" },
  { slug: "integrations", id: "access-tokens", label: "Access tokens", words: "tokens api bot" },
  { slug: "integrations", id: "prometheus-metrics", label: "Prometheus metrics", words: "metrics prometheus grafana analytics monitoring" },
];

/**
 * The pages of a group's settings, as a project's: `settings` (general) and `settings/<slug>`.
 * `org`: an organization's only (a top-level group); `group`: not a user's namespace's. The
 * sidebar, the breadcrumbs and the routing all read this; `pages/Group.tsx` maps each slug to
 * its page.
 */
export const GROUP_SETTINGS_PAGES = [
  { slug: "", label: "General" },
  { slug: "organization", label: "Organization", org: true },
  { slug: "ci_cd", label: "CI/CD", group: true },
  { slug: "automation", label: "Automation" },
  { slug: "integrations", label: "Integrations" },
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
export const GROUP_SETTINGS_SECTIONS: { slug: GroupSettingsSlug; id: string; label: string; words?: string }[] = [
  { slug: "", id: "picture", label: "Picture", words: "avatar image logo" },
  { slug: "", id: "general", label: "Name and visibility", words: "description private public internal" },
  { slug: "", id: "path", label: "Path and place", words: "rename move transfer address url parent organization" },
  { slug: "", id: "danger-zone", label: "Danger zone", words: "delete remove" },
  { slug: "organization", id: "policy", label: "Organization policy", words: "two-factor 2fa maximum visibility create projects subgroups" },
  { slug: "organization", id: "storage", label: "Storage", words: "quota size disk usage" },
  { slug: "ci_cd", id: "runners", label: "Runners", words: "group runners" },
  { slug: "ci_cd", id: "variables", label: "CI/CD variables", words: "variables secrets environment" },
  { slug: "automation", id: "dependency-updates", label: "Dependency updates", words: "renovate" },
  { slug: "automation", id: "security-scanning", label: "Security scanning", words: "sast secrets dependencies sbom trivy semgrep" },
  { slug: "integrations", id: "webhooks", label: "Webhooks", words: "hooks slack discord teams matrix mattermost" },
  { slug: "integrations", id: "access-tokens", label: "Access tokens", words: "tokens api bot" },
  { slug: "integrations", id: "deploy-tokens", label: "Deploy tokens", words: "clone credentials" },
];

/** The sections of the settings pages this group has. */
export function groupSettingsSections(g: { is_org: boolean; kind: string }) {
  const pages = new Set<string>(groupSettingsPages(g).map((s) => s.slug));
  return GROUP_SETTINGS_SECTIONS.filter((s) => pages.has(s.slug));
}
