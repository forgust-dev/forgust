import { test, expect, SEED, apiCall, at } from "./fixtures";

// The administrator's list of projects and groups: a table, as Users' rows, their actions under a ⋯.

test("admin: Projects | Groups are tabs; a row's visibility is a badge, its actions under its ⋯", async ({ page }) => {
  const api = await apiCall(page);
  const group = await api("get", `/resolve?path=${SEED.group}`);
  const n = Date.now() % 1_000_000;
  const project = await api("post", "/projects", { namespace_id: group.id, name: `Admin row ${n}`, path: `admin-row-${n}`, visibility: "private" });
  const path = `${SEED.group}/admin-row-${n}`;
  // the rows of a search come once it is answered: a menu opened on the rows before goes with them
  const searched = (what: string, term: string) => page.waitForResponse((r) => r.url().includes(`/api/v1/admin/${what}?search=${encodeURIComponent(term)}`));
  try {
    await page.goto("/admin/projects");
    const tabs = page.getByRole("navigation", { name: "Show" });
    await expect(tabs.getByRole("button", { name: "Projects", exact: true })).toHaveAttribute("aria-pressed", "true");
    const projects = searched("projects", `admin-row-${n}`);
    await page.getByPlaceholder("Path or name").fill(`admin-row-${n}`);
    await projects;
    const row = page.getByRole("row").filter({ has: page.getByRole("link", { name: path, exact: true }) });
    await expect(row.locator(".badge")).toHaveText(/Private/);
    // no buttons left on the row: its ⋯ holds them
    await expect(row.getByRole("button", { name: "Repack" })).toHaveCount(0);
    const actions = row.getByRole("button", { name: `Actions for ${path}`, exact: true });
    await actions.click();
    await page.getByRole("menuitem", { name: "Repack" }).click();
    await expect(page.getByText(`${path}: repack queued`)).toBeVisible();
    // Settings is a link: the project's settings
    await actions.click();
    await expect(page.getByRole("menuitem", { name: "Settings" })).toHaveAttribute("href", `/${path}/-/settings`);
    await page.getByRole("menuitem", { name: "Settings" }).click();
    await at(page, `/${path}/-/settings`);

    // the groups, the same way
    await page.goto("/admin/projects");
    await tabs.getByRole("button", { name: "Groups", exact: true }).click();
    await expect(tabs.getByRole("button", { name: "Groups", exact: true })).toHaveAttribute("aria-pressed", "true");
    const groups = searched("groups", SEED.group);
    await page.getByPlaceholder("Path or name").fill(SEED.group);
    await groups;
    const groupRow = page.getByRole("row").filter({ has: page.getByRole("link", { name: SEED.group, exact: true }) });
    await expect(groupRow.locator(".badge")).toHaveText(/Private|Internal|Public/);
    await groupRow.getByRole("button", { name: `Actions for ${SEED.group}`, exact: true }).click();
    await page.getByRole("menuitem", { name: "Settings" }).click();
    await at(page, `/${SEED.group}/-/settings`);
  } finally {
    await api("delete", `/projects/${project.id}`);
  }
});

test("who can see a project is said alike: on its page and in the list of projects", async ({ page }) => {
  const api = await apiCall(page);
  const n = Date.now() % 1_000_000;
  // the signed-in user's own: a project of a private group cannot be internal
  const project = await api("post", "/projects", { name: `Seen by ${n}`, path: `seen-by-${n}`, visibility: "internal" });
  try {
    await page.goto(`/${project.full_path}`);
    const badge = page.locator(".repo-head .badge", { hasText: "Internal" });
    await expect(badge).toBeVisible();
    // a building: the shield says protected
    await expect(badge.locator("svg")).toHaveClass(/lucide-building/);
    await page.goto("/dashboard/projects");
    const said = page.locator(".project-row", { hasText: `/seen-by-${n}` }).locator(".vis");
    await expect(said).toHaveText("Internal");
    await expect(said.locator("svg")).toHaveClass(/lucide-building/);
  } finally {
    await page.goto("about:blank");
    await api("delete", `/projects/${project.id}`);
  }
});
