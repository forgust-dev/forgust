import { test, expect, SEED, ADMIN, apiCall, at, isMobile } from "./fixtures";

// Moving a group or a project names its new place as sharing does: groups suggested as you type
// (PlaceField), where it is now and itself left out.

test("a group moves where it is picked, and back to the top", async ({ page }) => {
  test.skip(isMobile(page), "the form is the same on a phone");
  const api = await apiCall(page);
  const k = Date.now() % 1_000_000;
  const place = await api("post", "/groups", { name: `Place ${k}`, path: `place-${k}` });
  const mover = await api("post", "/groups", { name: `Mover ${k}`, path: `mover-${k}` });
  try {
    await page.goto(`/mover-${k}/-/settings`);
    const field = page.getByPlaceholder("Search by name or path");
    const form = page.locator("form", { has: field });
    await field.click();
    await field.fill(`place-${k}`);
    await page.getByRole("option", { name: new RegExp(`Place ${k}`) }).click();
    await expect(field).toHaveValue(`place-${k}`);
    await form.getByRole("button", { name: "Move", exact: true }).click();
    await at(page, `/place-${k}/mover-${k}/-/settings`);
    expect((await api("get", `/resolve?path=place-${k}/mover-${k}`)).kind).toBe("group");
    // where it is now and itself are not offered
    await page.reload();
    await field.click();
    await field.fill(String(k));
    await expect(page.getByText("No group matches")).toBeVisible();
    await expect(page.getByRole("option", { name: new RegExp(`Place ${k}`) })).toHaveCount(0);
    // empty: a top-level organization again
    await field.fill("");
    await page.keyboard.press("Escape");
    await form.getByRole("button", { name: "Make it an organization" }).click();
    await at(page, `/mover-${k}/-/settings`);
    expect((await api("get", `/resolve?path=mover-${k}`)).kind).toBe("group");
  } finally {
    await api("delete", `/groups/${mover.id}`);
    await api("delete", `/groups/${place.id}`);
  }
});

test("a project moves where it is picked, to its owner's namespace too; a path that is no place moves nothing", async ({ page }) => {
  test.skip(isMobile(page), "the form is the same on a phone");
  const api = await apiCall(page);
  const k = Date.now() % 1_000_000;
  const group = await api("get", `/resolve?path=${SEED.group}`);
  const dest = await api("post", "/groups", { name: `Dest ${k}`, path: `dest-${k}` });
  const project = await api("post", "/projects", { namespace_id: group.id, name: `Moved ${k}`, path: `moved-${k}` });
  try {
    await page.goto(`/${SEED.group}/moved-${k}/-/settings`);
    const field = page.getByPlaceholder("Search by name or path");
    const form = page.locator("form", { has: field });
    // a path that is no group: said, and nothing moves
    await field.fill(`nowhere-${k}`);
    await expect(page.getByText("No group matches")).toBeVisible();
    await page.keyboard.press("Escape");
    await form.getByRole("button", { name: "Move", exact: true }).click();
    await expect(page.locator(".alert.error, .error-box, [role=alert]").first()).toBeVisible();
    expect((await api("get", `/resolve?path=${SEED.group}/moved-${k}`)).kind).toBe("project");
    // a group picked from the list
    await field.fill(`dest-${k}`);
    await page.getByRole("option", { name: new RegExp(`Dest ${k}`) }).click();
    await form.getByRole("button", { name: "Move", exact: true }).click();
    await at(page, `/dest-${k}/moved-${k}/-/settings`);
    // the owner's own namespace, first in the list
    await field.click();
    await field.fill(ADMIN);
    await page.getByRole("option", { name: /Your personal namespace/ }).click();
    await expect(field).toHaveValue(ADMIN);
    await form.getByRole("button", { name: "Move", exact: true }).click();
    await at(page, `/${ADMIN}/moved-${k}/-/settings`);
    // where it is now is not offered
    await field.click();
    await field.fill(ADMIN);
    await expect(page.getByRole("option", { name: /Your personal namespace/ })).toHaveCount(0);
  } finally {
    await api("delete", `/projects/${project.id}`);
    await api("delete", `/groups/${dest.id}`);
  }
});
