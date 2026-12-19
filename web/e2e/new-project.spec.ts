import { test, expect, at, apiCall } from "./fixtures";

// A project is SHA-1 unless chosen otherwise, for good: the page says so, and a
// SHA-256 project says what it is on its Overview.

test("a project can be created with SHA-256 object ids", async ({ page }) => {
  const call = await apiCall(page);
  const path = `sha-${Date.now() % 1_000_000}`;
  await page.goto(`/new/project`);
  await page.getByLabel("Name").fill(path);
  // what almost nobody changes is one link that says what it is
  await page.getByRole("button", { name: "Standard storage, SHA-1" }).click();
  // the default, and why the choice is weighed
  const format = page.getByRole("combobox", { name: "Object format" });
  await expect(format).toContainText("SHA-1");
  await expect(page.getByText("Permanent. A SHA-256 project can't be mirrored")).toBeVisible();
  await format.click();
  await page.getByRole("option", { name: /^SHA-256/ }).click();
  await expect(page.getByRole("button", { name: "Standard storage, SHA-256" })).toBeVisible();
  await page.getByRole("button", { name: "Create project" }).click();

  await at(page, new RegExp(`/${path}$`));
  await expect(page.locator(".page-head .pill", { hasText: "SHA-256" })).toBeVisible();
  // an empty one says how to start a repository it takes
  await expect(page.getByText("Push an existing SHA-256 repository:")).toBeVisible();
  await expect(page.getByText("git init --object-format=sha256")).toBeVisible();
  const fullPath = await page.evaluate(() => location.pathname.slice(1));
  const { id } = await call("get", `/resolve?path=${fullPath}`);
  expect((await call("get", `/projects/${id}`)).object_format).toBe("sha256");
  await page.goto("about:blank");
  await call("delete", `/projects/${id}`);
});

test("an organization, a subgroup and a project in it: each address follows its name until it is written", async ({ page }) => {
  const call = await apiCall(page);
  const n = Date.now() % 1_000_000;
  await page.goto("/new/group");
  await expect(page.getByRole("button", { name: "Create organization" })).toBeDisabled();
  await page.getByLabel("Name").fill(`Café du coin ${n}`);
  await expect(page.getByLabel("Path")).toHaveValue(`cafe-du-coin-${n}`);
  await page.getByRole("button", { name: "Create organization" }).click();
  await at(page, new RegExp(`^/cafe-du-coin-${n}$`));
  const { id } = await call("get", `/resolve?path=cafe-du-coin-${n}`);
  try {
    // inside it: its address comes first
    await page.goto(`/new/group?parent=${id}`);
    await expect(page.getByRole("heading", { name: "New subgroup" })).toBeVisible();
    const address = page.getByRole("group", { name: "Address" });
    await expect(address).toContainText(`cafe-du-coin-${n}/`);
    await page.getByLabel("Name").fill("Back office");
    await page.getByLabel("Path").fill("back");
    await page.getByLabel("Name").fill("Back office, kitchen");
    await expect(page.getByLabel("Path")).toHaveValue("back");
    await page.getByRole("button", { name: "Create subgroup" }).click();
    await at(page, new RegExp(`^/cafe-du-coin-${n}/back$`));
    // a project from there goes there
    await page.getByRole("link", { name: "New project" }).first().click();
    await expect(page.getByRole("combobox", { name: "Owner" })).toContainText(`cafe-du-coin-${n}/back`);
    await page.getByLabel("Name").fill("Tills");
    // more visible than its group: refused, said over the buttons, and nothing written is lost
    await page.getByRole("combobox", { name: "Visibility" }).click();
    await page.getByRole("option", { name: /^Public/ }).click();
    await page.getByRole("button", { name: "Create project" }).click();
    await expect(page.locator(".alert.error")).toBeVisible();
    await expect(page.getByLabel("Name")).toHaveValue("Tills");
    await page.getByRole("combobox", { name: "Visibility" }).click();
    await page.getByRole("option", { name: /^Private/ }).click();
    await page.getByRole("button", { name: "Create project" }).click();
    await at(page, new RegExp(`^/cafe-du-coin-${n}/back/tills$`));
  } finally {
    await page.goto("about:blank");
    // from the inside out: a group that holds something is not deleted
    for (const [path, kind] of [["/back/tills", "projects"], ["/back", "groups"], ["", "groups"]]) {
      const there = await page.request.get(`/api/v1/resolve?path=cafe-du-coin-${n}${path}`);
      if (there.ok()) await call("delete", `/${kind}/${(await there.json()).id}`);
    }
  }
});
