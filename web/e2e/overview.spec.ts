import { test, expect, P, at, isMobile, freshProject } from "./fixtures";

// A project opens on its Overview: what it is and where it is; its files are Code's Files page.

test("a project opens on its Overview, and Code holds only its code", async ({ page }) => {
  await page.goto(P);
  const menu = page.locator(".sidebar");
  if (!isMobile(page)) await expect(menu.locator(".side-link.active")).toHaveText(/Overview/);
  // the facts in one line, the README, and what the project holds
  await expect(page.locator(".repo-facts")).toContainText(/Active (just now|.* ago)/);
  await expect(page.locator(".repo-facts")).toContainText(/\d+ commits?/);
  await expect(page.locator("#readme")).toContainText("A fixture project");
  await expect(page.getByRole("complementary", { name: "About this project" })).toBeVisible();
  await expect(page.locator(".page-head").getByRole("button", { name: "Clone" })).toBeVisible();
  // the default branch's last 20 weeks, as Analytics counts them: in the background, after a push
  const activity = page.getByRole("region", { name: "Activity" });
  await expect(activity).toContainText(/\d+ commits? on main in 20 weeks, by \d+ (person|people)/, { timeout: 20_000 });
  await expect(activity.getByRole("link", { name: "Analytics" })).toHaveAttribute("href", `${P}/-/analytics`);
  // no files here: they are Code's
  await expect(page.locator(".tree-row")).toHaveCount(0);
  // on a phone the bar keeps to the sections
  if (isMobile(page)) await expect(page.locator(".bottom-bar")).not.toContainText("Overview");

  // Code: the files and the README, at an address of their own, without the project's head
  if (isMobile(page)) await page.getByLabel("Open navigation").click();
  await menu.getByRole("link", { name: "Code" }).click();
  await at(page, `${P}/-/tree/main`);
  // on a phone the drawer stays open on Code's pages: a page closes it
  if (isMobile(page)) {
    await menu.getByRole("link", { name: "Files" }).click();
    await expect(menu).not.toBeInViewport();
  }
  await expect(page.locator(".tree-row").first()).toBeVisible();
  await expect(page.locator("#readme")).toBeVisible();
  await expect(page.locator(".page-head.repo-head")).toHaveCount(0);
  await expect(page.getByRole("complementary", { name: "About this project" })).toHaveCount(0);
  // a folder's ".." leads back to the Files page, not to the Overview
  await page.locator(".tree-row a.tree-name", { hasText: "src" }).click();
  await page.getByRole("link", { name: "..", exact: true }).click();
  await at(page, `${P}/-/tree/main`);
});

test("For you: what waits on whoever can act on it, nothing for a guest or a reporter", async ({ page, browser }) => {
  test.skip(isMobile(page), "the same page; the desktop run covers it");
  const { project, web, api, remove } = await freshProject(page, "overview", { "README.md": "# Overview\n\nWhat this project is.\n" });
  const username = `guest${Date.now() % 1_000_000}`;
  const pw = "a-long-test-password";
  const user = await api("post", "/admin/users", { username, email: `${username}@example.com`, password: pw });
  const guest = await browser.newContext({ storageState: { cookies: [], origins: [] } });
  try {
    // a tag without a release waits on those who release
    await api("post", `/projects/${project.id}/repository/tags`, { tag_name: "v0.1.0", ref: "main" });
    await page.goto(web);
    const forYou = page.getByRole("region", { name: "For you" });
    await expect(forYou).toContainText("v0.1.0 has no release");
    await expect(forYou.getByRole("link", { name: "Release v0.1.0" })).toHaveAttribute("href", `${web}/-/releases/new?tag=v0.1.0`);
    // a guest has nothing to do here; on a private project it does not read the code either
    const member = (level: string) => api("post", `/projects/${project.id}/members`, { username, access_level: level });
    await member("guest");
    const g = await guest.newPage();
    await g.goto("/login");
    await g.getByLabel("Username or email").fill(username);
    await g.getByLabel("Password").fill(pw);
    await g.getByRole("button", { name: "Sign in", exact: true }).click();
    await expect.poll(() => g.evaluate(() => location.pathname)).not.toBe("/login");
    await g.goto(web);
    await expect(g.locator(".page-head h1")).toBeVisible();
    await expect(g.getByText("You can see this project but not its code")).toBeVisible();
    await expect(g.getByRole("region", { name: "For you" })).toHaveCount(0);
    // a reporter reads what the project is, and has nothing to do here either
    await api("delete", `/projects/${project.id}/members/${user.id}`);
    await member("reporter");
    await g.reload();
    await expect(g.locator("#readme")).toContainText("What this project is.");
    await expect(g.locator(".repo-facts")).toBeVisible();
    await expect(g.getByRole("region", { name: "For you" })).toHaveCount(0);
  } finally {
    await guest.close();
    await api("delete", `/admin/users/${user.id}`);
    await remove();
  }
});
