import { test, expect, apiCall, at, isMobile } from "./fixtures";

// A group's settings are pages, as a project's: Settings opens the first one and the menu slides to
// them; Ctrl+K finds each section; an old link to a section of the single page there was leads to
// the page that holds it now.

test("a group's settings are pages, with the project's sub-menu", async ({ page }) => {
  const api = await apiCall(page);
  const k = Date.now() % 1_000_000;
  const org = await api("post", "/groups", { name: `Org ${k}`, path: `org-${k}` });
  const team = await api("post", "/groups", { name: `Team ${k}`, path: `team-${k}`, parent_id: org.id });
  const web = `/org-${k}`;
  const menu = page.locator(isMobile(page) ? ".bottom-bar" : ".sidebar");
  // on a phone, Settings opens on the list of its pages
  const pages = isMobile(page) ? page.locator(".menu-page") : menu.getByRole("group", { name: "Settings" });
  const names = isMobile(page) ? pages.locator("strong") : pages.getByRole("link");
  try {
    await page.goto(web);
    await menu.getByRole("link", { name: "Settings" }).click();
    await at(page, `${web}/-/settings`);
    // its pages under its name, Back to the group's Overview first
    await expect(names).toHaveText(["General", "Organization", "CI/CD", "Automation", "Machine access", "Integrations"]);
    if (!isMobile(page)) {
      await expect(menu.locator(".side-link.back")).toHaveText("Overview");
      await expect(pages.getByRole("link", { name: "General" })).toHaveClass(/active/);
    }
    await pages.getByRole("link", { name: "Integrations" }).click();
    await at(page, `${web}/-/settings/integrations`);
    await expect(page.getByRole("heading", { name: "Webhooks", exact: true })).toBeVisible();
    // the rest of the group's pages under them, a click away
    if (isMobile(page)) {
      await page.locator(".phone-back").click();
      await expect(names).toHaveCount(6);
      await menu.getByRole("link", { name: "Overview" }).click();
    } else {
      await expect(menu.locator(".side-bottom .side-link")).toHaveText(["Analytics", "Members"]);
      await menu.locator(".side-link.back").click();
    }
    await at(page, web);
    // an old link to a section that has its own page now
    await page.goto(`${web}/-/settings#variables`);
    await at(page, `${web}/-/settings/ci_cd#variables`);
    await expect(page.locator("#variables")).toBeInViewport();
    // a subgroup has no organization of its own
    await page.goto(`${web}/team-${k}/-/settings`);
    await expect(names).toHaveText(["General", "CI/CD", "Automation", "Machine access", "Integrations"]);
    await page.goto(`${web}/team-${k}/-/settings/general`);
    await expect(page.getByRole("heading", { name: "Path and place" })).toBeVisible();
    await page.goto(`${web}/-/settings/organization`);
    await expect(page.getByRole("heading", { name: "Organization policy" })).toBeVisible();
    await page.goto(`${web}/team-${k}/-/settings/organization`);
    await expect(page.getByRole("heading", { name: "Not found" })).toBeVisible();
  } finally {
    await api("delete", `/groups/${team.id}`);
    await api("delete", `/groups/${org.id}`);
  }
});

test("the palette finds each section of a group's settings", async ({ page }) => {
  const api = await apiCall(page);
  const k = Date.now() % 1_000_000;
  const org = await api("post", "/groups", { name: `Found ${k}`, path: `found-${k}` });
  try {
    await page.goto(`/found-${k}`);
    await expect(page.getByRole("heading", { name: `Found ${k}` })).toBeVisible();
    await page.keyboard.press("Control+k");
    const dialog = page.getByRole("dialog", { name: "Search" });
    await dialog.locator("input").fill("deploy token");
    await expect(dialog.getByRole("option", { selected: true })).toHaveText("Settings › Machine access");
    await page.keyboard.press("Enter");
    await at(page, `/found-${k}/-/settings/machine_access`);
    await expect(page.locator("#machine-access")).toBeInViewport();
    // where the deploy tokens were before
    await page.goto(`/found-${k}/-/settings/integrations#deploy-tokens`);
    await at(page, `/found-${k}/-/settings/machine_access`);
  } finally {
    await api("delete", `/groups/${org.id}`);
  }
});
