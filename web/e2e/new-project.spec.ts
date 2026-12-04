import { test, expect, at, apiCall } from "./fixtures";

// A project is SHA-1 unless chosen otherwise, for good: the page says so, and a
// SHA-256 project says what it is on its Overview.

test("a project can be created with SHA-256 object ids", async ({ page }) => {
  const call = await apiCall(page);
  const path = `sha-${Date.now() % 1_000_000}`;
  await page.goto(`/new/project`);
  await page.getByLabel("Project name").fill(path);
  // the default, and why the choice is weighed
  const format = page.getByRole("combobox", { name: "Object format" });
  await expect(format).toContainText("SHA-1");
  await expect(page.getByText("Permanent. A SHA-256 project can't be mirrored")).toBeVisible();
  await format.click();
  await page.getByRole("option", { name: /^SHA-256/ }).click();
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
