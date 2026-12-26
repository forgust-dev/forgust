import { test, expect, P, apiCall, freshProject, isMobile } from "./fixtures";
import { pushTo } from "./image";

// A form of several fields saves with its one Save, grey until something in it changes, "Saved"
// beside it after (SaveRow, useSaved); a switch whose options say what gets deleted waits for it.

test("the profile saves with one Save, Saved after", async ({ page }) => {
  test.skip(isMobile(page), "the form is the same on a phone");
  const api = await apiCall(page);
  const me = await api("get", "/user");
  await page.goto("/profile");
  const form = page.locator("section", { has: page.getByRole("heading", { name: "Profile", exact: true }) }).locator("form");
  const name = form.getByLabel("Name", { exact: true });
  const save = form.getByRole("button", { name: "Save", exact: true });
  try {
    await expect(name).toHaveValue(me.name ?? "");
    await expect(save).toBeDisabled();
    await name.fill("Root Saved Once");
    await save.click();
    await expect(form.getByRole("status")).toContainText("Saved");
    await expect(save).toBeDisabled();
    await page.reload();
    await expect(name).toHaveValue("Root Saved Once");
  } finally {
    await api("put", "/user", { name: me.name ?? "", email: me.email });
  }
});

test("the default storage quota saves as every setting does", async ({ page }) => {
  test.skip(isMobile(page), "instance-wide setting: desktop run only");
  const api = await apiCall(page);
  const was = (await api("get", "/admin/storage")).default_quota ?? null;
  await page.goto("/admin/storage");
  const field = page.getByLabel("Default quota (GB)");
  const form = page.locator("form", { has: field });
  const save = form.getByRole("button", { name: "Save", exact: true });
  try {
    await expect(save).toBeDisabled();
    await field.fill("5");
    await save.click();
    await expect(form.getByRole("status")).toContainText("Saved");
    await expect(save).toBeDisabled();
    await page.reload();
    await expect(field).toHaveValue("5");
    // empty: no quota again
    await field.fill("");
    await save.click();
    await expect(form.getByRole("status")).toContainText("Saved");
    await page.reload();
    await expect(field).toHaveValue("");
  } finally {
    await api("put", "/admin/storage/quota", { bytes: was });
  }
});

test("the registry's cleanup is said in words, changed in a window, and runs once asked", async ({ page, request }) => {
  test.skip(isMobile(page), "the form is the same on a phone");
  const { project, web, api, remove } = await freshProject(page, "cleanup", { "README.md": "# Cleanup\n" });
  const policy = `/projects/${project.id}/registry/cleanup_policy`;
  try {
    // two images to go, one of them under two tags, and the one to keep
    const { bearer } = await pushTo(request, project.full_path, ["1.0.0"]);
    await pushTo(request, project.full_path, ["1.1.0", "stable"], { bearer });
    await pushTo(request, project.full_path, ["1.2.0", "latest"], { bearer });
    await page.goto(`${web}/-/container_registry`);
    const card = page.getByRole("region", { name: "Cleanup", exact: true });
    await expect(card).toContainText("Off: everything stays until someone deletes it.");
    const window_ = page.getByRole("dialog", { name: "Change the cleanup" });
    const on = window_.getByRole("switch", { name: "Clean up tags every day" });
    const save = window_.getByRole("button", { name: "Save", exact: true });
    const change = () => card.getByRole("button", { name: "Change" }).click();

    // its options once it is on; flipping it saved nothing
    await change();
    await expect(on).not.toBeChecked();
    await on.click();
    await window_.getByLabel("Keep the newest").fill("1");
    await window_.getByLabel("Remove tags older than (days)").fill("");
    expect((await api("get", policy)).enabled).toBe(false);
    // what it would remove is said before it is saved
    await expect(window_.getByRole("group", { name: "What it would remove now" })).toContainText("stable");
    await expect(window_.locator("details")).not.toHaveAttribute("open");
    await save.click();
    await expect(window_).toHaveCount(0);
    await expect(card).toContainText("Cleanup, every day");
    await expect(card).toContainText("Keeps the newest of each image. Removes the others. Today, it would remove 3 tags.");

    // it asks, naming them; then there is nothing left to run it for
    await card.getByRole("button", { name: "Run now" }).click();
    const asked = page.getByRole("alertdialog");
    for (const tag of ["1.0.0", "1.1.0", "stable"]) await expect(asked).toContainText(`${project.path}:${tag}`);
    await asked.getByRole("button", { name: "Remove tags" }).click();
    await expect(page.getByText(/^3 tags removed\. The space/)).toBeVisible();
    await expect(card).toContainText("Today, it would remove nothing.");
    await expect(card.getByRole("button", { name: "Run now" })).toHaveCount(0);
    await expect(page.getByRole("region", { name: `Image ${project.path}`, exact: true })).toContainText("2 tags");

    // chosen by their names, the card says the pattern and its fields are open
    await change();
    await window_.locator("summary").click();
    await window_.getByLabel("Tags that may be removed").fill("dev-.*");
    await save.click();
    await expect(card).toContainText("Removes only tags that match dev-.*.");
    await change();
    await expect(window_.getByLabel("Tags that may be removed")).toHaveValue("dev-.*");
    // off again, once saved
    await on.click();
    await save.click();
    await expect(card).toContainText("Off: everything stays until someone deletes it.");
    expect((await api("get", policy)).enabled).toBe(false);

    // the project's log keeps that it ran, and what it took
    await page.goto(`${web}/-/audit`);
    await expect(page.getByText(/ran the registry's cleanup: 3\stags removed$/)).toBeVisible();
  } finally {
    await remove();
  }
});
