import { test, expect, freshProject } from "./fixtures";

// File and branch names are names, not URL syntax: a `#`, `?`, `%` or space in
// them is encoded in links, and an address with a malformed escape shows a page.

test("a file named with # and % opens from the tree", async ({ page }) => {
  const { web, remove } = await freshProject(page, "names", { "100% #1.md": "# Odd name\n", "README.md": "# Names\n" });
  try {
    await page.goto(`${web}/-/tree/main`);
    // the tree's link (beside the view; on a phone, the page)
    await page.getByRole("link", { name: "100% #1.md", exact: true }).first().click();
    await expect.poll(() => page.evaluate(() => location.pathname)).toContain("100%25%20%231.md");
    await expect(page.getByRole("heading", { name: "Odd name" })).toBeVisible();
    // a `%` typed as is in the address: a page (not found), not a blank window
    await page.goto(`${web}/-/blob/main/100%.md`);
    await expect(page.locator("#root")).not.toBeEmpty();
  } finally {
    await remove();
  }
});

// Each file shows an icon of its type, in its color, unless turned off in Your settings ›
// Appearance (per browser): then all files take the same plain icon.
test("file icons by type, turned off and on in Appearance", async ({ page }) => {
  const { web, remove } = await freshProject(page, "icons", { "main.rs": "fn main() {}\n", "README.md": "# Icons\n" });
  try {
    await page.goto(`${web}/-/tree/main`);
    await expect(page.getByRole("link", { name: "main.rs", exact: true }).first()).toBeVisible();
    await expect(page.locator("svg.fi-orange").first()).toBeVisible();
    await page.goto("/profile/appearance");
    const icons = page.getByRole("switch", { name: "Show an icon per file type" });
    await expect(icons).toBeChecked();
    await icons.click();
    await expect(icons).toBeChecked({ checked: false });
    await page.goto(`${web}/-/tree/main`);
    await expect(page.getByRole("link", { name: "main.rs", exact: true }).first()).toBeVisible();
    await expect(page.locator("svg.fi")).toHaveCount(0);
    await page.goto("/profile/appearance");
    await icons.click();
    await expect(icons).toBeChecked();
  } finally {
    await remove();
  }
});
