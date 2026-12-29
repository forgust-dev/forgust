import { test, expect, P, isMobile, apiCall } from "./fixtures";

// A window's button repeats the verb that opened it ("Add a user" → Add user); one that edits says Save.

test("a window's button: Add a user, then Add user", async ({ page }) => {
  test.skip(isMobile(page), "the window is the same on mobile");
  const api = await apiCall(page);
  const name = `window${Date.now() % 1_000_000}`;
  await page.goto("/admin/users");
  await page.getByRole("button", { name: "Add a user" }).click();
  const win = page.getByRole("dialog");
  try {
    await expect(win).toContainText("Add a user");
    await win.getByLabel("Username").fill(name);
    await win.getByLabel("Email").fill(`${name}@example.com`);
    // asked when the instance signs people in with a password
    const password = win.getByLabel(/^Initial password/);
    if (await password.count()) await password.fill("window-pass-123456789");
    await win.getByRole("button", { name: "Add user", exact: true }).click();
    await expect(win).toHaveCount(0);
    await expect(page.locator(".admin-user", { hasText: `@${name}` })).toBeVisible();
  } finally {
    const found = (await api("get", `/admin/users?search=${name}`)) as { id: number; username: string }[];
    for (const u of found) if (u.username === name) await api("delete", `/admin/users/${u.id}`);
  }
});

test("a window's button: Add schedule, then Save once it edits", async ({ page }) => {
  test.skip(isMobile(page), "the window is the same on mobile");
  const api = await apiCall(page);
  const pid = (await api("get", `/resolve?path=${P.slice(1)}`)).id;
  const name = `Window ${Date.now() % 1_000_000}`;
  try {
    await page.goto(`${P}/-/pipeline_schedules`);
    await page.getByRole("button", { name: "Add a schedule" }).click();
    await page.getByPlaceholder("Nightly build").fill(name);
    await page.getByRole("dialog").getByRole("button", { name: "Add schedule", exact: true }).click();
    const row = page.getByRole("article", { name: `Schedule ${name}` });
    await row.getByRole("button", { name: `Actions for ${name}` }).click();
    await page.getByRole("menuitem", { name: "Edit" }).click();
    const win = page.getByRole("dialog");
    await expect(win).toContainText("Edit the schedule");
    await expect(win.getByRole("button", { name: "Save", exact: true })).toBeVisible();
    await expect(win.getByRole("button", { name: "Add schedule" })).toHaveCount(0);
    await win.getByRole("button", { name: "Cancel" }).click();
    await expect(win).toHaveCount(0);
  } finally {
    const schedules = (await api("get", `/projects/${pid}/pipeline_schedules`)) as { id: number; description: string }[];
    for (const s of schedules) if (s.description === name) await api("delete", `/projects/${pid}/pipeline_schedules/${s.id}`);
  }
});
