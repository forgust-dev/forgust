import { test, expect, SEED, apiCall, freshProject } from "./fixtures";

// Repository settings > Mirroring: a mirror is added in a window (after a confirmation) that
// follows its first update, and corrects it when it is refused. Addresses are public: servers
// refuse private ones (this one, too) unless `features.imports_allow_local` is on.

const MIRRORING = "/-/settings/repository#mirroring";

test("a mirror whose first update is refused is corrected, or leaves nothing", async ({ page }) => {
  const url = `https://example.com/forgust-e2e/mirror-${Date.now()}`;
  await page.goto("/");
  const { web, remove } = await freshProject(page, "mirrored", { "README.md": "# Mirrored\n" });
  await page.goto(web + MIRRORING);
  const section = page.locator("#mirroring");
  await expect(section.getByText("No mirrors.")).toBeVisible();
  await section.getByRole("button", { name: "Add a mirror" }).click();
  const win = page.getByRole("dialog", { name: "Add a mirror" });
  const step = win.locator("[aria-current=step]");
  const address = win.getByRole("textbox", { name: /^Repository address/ });
  const push = page.getByRole("alertdialog").getByRole("button", { name: "Push mirror" });
  await expect(step).toContainText("Settings");
  await address.fill(`${url}.git`);
  await win.getByRole("button", { name: "Next" }).click();
  await push.click();

  // there is no repository there: its window says so, and only its buttons close it
  await expect(step).toContainText("First update");
  await expect(win.getByRole("button", { name: "Try again" })).toBeVisible({ timeout: 15_000 });
  await expect(win.getByText(/The first update failed|has no such repository/)).toBeVisible();
  await page.keyboard.press("Escape");

  // back to its settings, as they were; another address is asked about again
  await win.getByRole("button", { name: "Back" }).click();
  await expect(step).toContainText("Settings");
  await expect(address).toHaveValue(`${url}.git`);
  await address.fill(`${url}-2.git`);
  await win.getByRole("button", { name: "Next" }).click();
  await push.click();
  await expect(win.getByRole("button", { name: "Try again" })).toBeVisible({ timeout: 15_000 });

  // the corrected one in place of the first, and none once canceled
  const row = section.locator(".mirror-row");
  await expect(row).toHaveCount(1);
  await expect(row).toContainText(`${url}-2.git`);
  await win.getByRole("button", { name: "Cancel" }).click();
  await expect(win).toHaveCount(0);
  await expect(section.getByText("No mirrors.")).toBeVisible();
  await remove();
});

test("a mirror whose first update goes through says what went where", async ({ page }) => {
  // the server's answers, made here: none waits, then one that goes through at the second look
  const mirror = { id: 1, direction: "push", url: "https://example.com/acme/shop.git", enabled: true, has_token: true, interval_minutes: 60 };
  let looks = -1;
  await page.route(/\/projects\/\d+\/mirrors$/, (r) => {
    if (r.request().method() === "POST") looks = 0;
    else if (looks >= 0) looks++;
    const now = new Date().toISOString();
    return r.fulfill({ json: looks < 0 ? [] : [looks < 2 ? mirror : { ...mirror, last_success_at: now, last_update_at: now }] });
  });
  await page.goto("/");
  const { web, remove } = await freshProject(page, "mirrored", { "README.md": "# Mirrored\n" });
  await page.goto(web + MIRRORING);
  await page.getByRole("button", { name: "Add a mirror" }).click();
  const win = page.getByRole("dialog", { name: "Add a mirror" });
  await win.getByRole("textbox", { name: /^Repository address/ }).fill(mirror.url);
  await win.getByRole("button", { name: "Next" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Push mirror" }).click();
  await expect(win.getByText("Sending every branch and tag to example.com/acme/shop…")).toBeVisible();
  await expect(win.getByText("example.com/acme/shop now has every branch and tag.")).toBeVisible();
  await win.getByRole("button", { name: "Done" }).click();
  await expect(win).toHaveCount(0);
  await expect(page.locator(".mirror-row")).toContainText("Updated just now");
  await remove();
});

test("a mirror is paused and deleted in the repository settings", async ({ page }) => {
  await page.goto("/");
  const api = await apiCall(page);
  const project = await api("get", `/resolve?path=${SEED.group}/${SEED.other}`);
  const url = `https://example.com/forgust-e2e/mirror-${Date.now()}.git`;
  await api("post", `/projects/${project.id}/mirrors`, { direction: "push", url });
  await page.goto(`/${SEED.group}/${SEED.other}${MIRRORING}`);
  const section = page.locator("#mirroring");
  const row = section.locator(".mirror-row");
  await expect(row).toContainText(url);
  await expect(row).toContainText("Push");
  // its first update reports
  await expect(row.getByText(/Updated|Failed/)).toBeVisible({ timeout: 15_000 });

  await row.getByRole("button", { name: "Pause" }).click();
  await expect(row.getByText("Paused")).toBeVisible();
  await row.getByRole("button", { name: `Delete mirror ${url}` }).click();
  await expect(page.getByRole("alertdialog")).toContainText(`Delete the push mirror ${url}?`);
  await page.getByRole("alertdialog").getByRole("button", { name: "Delete mirror" }).click();
  await expect(section.getByText("No mirrors.")).toBeVisible();
});
