import { test, expect, P, apiCall, isMobile } from "./fixtures";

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

test("the registry's cleanup waits for its Save, then runs", async ({ page }) => {
  test.skip(isMobile(page), "the form is the same on a phone");
  const api = await apiCall(page);
  const pid = (await api("get", `/resolve?path=${P.slice(1)}`)).id;
  const policy = `/projects/${pid}/registry/cleanup_policy`;
  const was = await api("get", policy);
  await page.goto(`${P}/-/container_registry`);
  const on = page.getByRole("switch", { name: "Clean up tags every day" });
  const form = page.locator("form", { has: on });
  const save = form.getByRole("button", { name: "Save", exact: true });
  try {
    await expect(on).not.toBeChecked();
    await expect(save).toBeDisabled();
    // its options once it is on; flipping it saved nothing
    await on.click();
    const keep = form.getByLabel("Keep the newest");
    await expect(keep).toBeVisible();
    expect((await api("get", policy)).enabled).toBe(false);
    await keep.fill("3");
    await save.click();
    await expect(form.getByRole("status")).toContainText("Saved");
    await page.reload();
    await expect(on).toBeChecked();
    await expect(keep).toHaveValue("3");
    // what it would remove is said before it runs: as many as the button then asks about
    const says = form.getByText(/^Now, it would remove/);
    await expect(says).toBeVisible();
    const run = form.getByRole("button", { name: "Run now" });
    if (/nothing/.test((await says.textContent()) ?? "")) await expect(run).toBeDisabled();
    else {
      await run.click();
      await page.getByRole("alertdialog").getByRole("button", { name: "Remove tags" }).click();
      await expect(page.getByText(/tags? removed\. The space/)).toBeVisible();
    }
    // off again, once saved
    await on.click();
    await save.click();
    await expect(form.getByRole("status")).toContainText("Saved");
    await page.reload();
    await expect(on).not.toBeChecked();
    expect((await api("get", policy)).enabled).toBe(false);
  } finally {
    await api("put", policy, was);
  }
});
