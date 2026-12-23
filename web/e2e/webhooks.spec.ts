import { test, expect, apiCall, P } from "./fixtures";

// A webhook's secret can be made in the form: a Standard Webhooks one, shown to be copied.

test("a webhook's secret can be generated and copied", async ({ page }) => {
  const api = await apiCall(page);
  const pid = (await api("get", `/resolve?path=${P.slice(1)}`)).id;
  const url = `https://hooks.example.com/signed-${Date.now()}`;
  await page.goto(`${P}/-/settings/integrations`);
  await page.getByRole("button", { name: "Add a webhook" }).click();
  const form = page.getByRole("form", { name: "New webhook" });
  await form.getByPlaceholder("https://ci.example.com/hooks/forgust").fill(url);
  await form.getByRole("button", { name: "Generate a secret" }).click();
  const made = await form.locator(".clone input").inputValue();
  expect(made).toMatch(/^whsec_[A-Za-z0-9+/]{43}=$/);
  await expect(form.locator(".password-input input")).toHaveValue(made);
  // another one typed: nothing to copy any more
  await form.locator(".password-input input").fill("mine");
  await expect(form.locator(".clone")).toHaveCount(0);
  await form.getByRole("button", { name: "Generate a secret" }).click();
  await expect(form.locator(".clone input")).not.toHaveValue(made);
  await form.getByRole("button", { name: "Add webhook" }).click();
  await expect(form).toHaveCount(0);
  const hook = (await api("get", `/projects/${pid}/hooks`)).find((h: { url: string }) => h.url === url);
  expect(hook).toBeTruthy();
  await api("delete", `/projects/${pid}/hooks/${hook.id}`);
});
