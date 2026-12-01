import { test, expect, P, at, isMobile } from "./fixtures";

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
