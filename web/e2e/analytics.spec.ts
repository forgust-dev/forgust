import { test, expect, freshProject, isMobile, at } from "./fixtures";

// A project's Analytics: its health from issues, merge requests and releases, over a period.
test("a project's analytics: response times, weekly activity, open ages, the period in the address", async ({ page }) => {
  const { project, web, api, remove } = await freshProject(page, "stats", {
    "README.md": "# Stats\n",
  });
  try {
    await api("post", `/projects/${project.id}/issues`, { title: "First" });
    await api("post", `/projects/${project.id}/issues`, { title: "Second" });

    await page.goto(web);
    if (isMobile(page)) await page.goto(`${web}/-/analytics`);
    // the menu's entry: the Overview's Activity card links to Analytics too
    else await page.locator(".sidebar").getByRole("link", { name: "Analytics" }).click();
    await at(page, `${web}/-/analytics`);
    await expect(page.getByRole("heading", { name: "Analytics" })).toBeVisible();

    // nobody answered yet: no timing, two waiting
    await expect(page.getByText("First response to an issue")).toBeVisible();
    await expect(page.getByText("none yet · 2 waiting")).toBeVisible();
    await expect(page.getByText("2 opened · 0 closed")).toBeVisible();
    await expect(page.getByRole("figure", { name: /Per week: Opened 2, Closed 0/ })).toBeVisible();
    // both issues are new; the other ages are one line
    const ages = page.getByRole("group", { name: "Open issues by age" });
    await expect(ages.getByText("Under a week")).toBeVisible();
    await expect(ages.getByText("None 1–4 weeks, 1–3 months, 3–12 months, over a year")).toBeVisible();
    await expect(page.getByText("No release yet.")).toBeVisible();
    // the first commit, counted in the background: its author shows up
    const people = page.locator(".card", { has: page.locator(".card-head", { hasText: /^Contributors$/ }) });
    await expect(people.getByText("Half of the commits by")).toBeVisible({ timeout: 15_000 });
    await expect(people.getByRole("group", { name: "Authors with the most commits" }).getByText("E2E")).toBeVisible();
    await expect(page.getByText("No review in this period.")).toBeVisible();

    // the period is kept in the address
    await page.getByRole("radio", { name: "1 year" }).click();
    await expect(page).toHaveURL(/\?days=365$/);
    await expect(page.getByText("2 opened · 0 closed")).toBeVisible();
    await page.reload();
    await expect(page.getByRole("radio", { name: "1 year" })).toBeChecked();

    // the CI tab keeps the period; the refs are a filter of their own
    await page.locator("nav.tabs").getByRole("link", { name: "CI", exact: true }).click();
    await at(page, `${web}/-/analytics/ci`);
    await expect(page).toHaveURL(/\?days=365$/);
    await expect(page.getByText("No job failed in this period.")).toBeVisible();
    await expect(page.getByText("No pipeline of the default branch has passed yet.")).toBeVisible();
    await page.getByLabel("Pipelines of").click();
    await page.getByRole("option", { name: "Default branch" }).click();
    await expect(page).toHaveURL(/ref=default/);

    // no coverage yet: how a job reports one
    await page.goto(`${web}/-/analytics/coverage`);
    await expect(page.getByText(/No pipeline of the default branch reported a coverage/)).toBeVisible();
    // the group's analytics: its projects side by side
    await page.goto(`/${web.split("/")[1]}`);
    if (isMobile(page)) await page.goto(`/${web.split("/")[1]}/-/analytics`);
    // the group's menu entry, as above
    else await page.locator(".sidebar").getByRole("link", { name: "Analytics" }).click();
    await expect(page.getByRole("heading", { name: "Analytics" })).toBeVisible();
    await page.locator("nav.tabs").getByRole("link", { name: "Projects", exact: true }).click();
    await expect(page.getByRole("link", { name: web.slice(1) })).toBeVisible();

    // its numbers in the instance's Prometheus metrics: off until a Maintainer turns them on
    await page.goto(`${web}/-/settings/integrations`);
    const toMetrics = page.getByRole("switch", { name: /analytics in the instance's metrics/ });
    await expect(toMetrics).not.toBeChecked();
    await toMetrics.click();
    await expect(toMetrics).toBeChecked();
    // it shows on before its save went through, which a reload would cut
    await expect(page.locator(".save-row", { has: toMetrics }).getByRole("status")).toHaveText("Saved");
    await page.reload();
    await expect(toMetrics).toBeChecked();

    // an unknown tab is not a page
    await page.goto(`${web}/-/analytics/nope`);
    await expect(page.getByRole("heading", { name: "Not found" })).toBeVisible();
  } finally {
    await remove();
  }
});
