import { test, expect, apiCall, P } from "./fixtures";

// A webhook's secret can be made in the form: a Standard Webhooks one, shown once the hook is added.

test("a webhook's generated secret is shown once, to be copied", async ({ page }) => {
  const api = await apiCall(page);
  const pid = (await api("get", `/resolve?path=${P.slice(1)}`)).id;
  const url = `https://hooks.example.com/signed-${Date.now()}`;
  await page.goto(`${P}/-/settings/integrations`);
  const open = page.getByRole("button", { name: "Add a webhook" });
  const win = page.getByRole("dialog");
  const secret = win.locator(".password-input input");
  const add = async (to: string) => {
    await open.click();
    await win.getByPlaceholder("https://ci.example.com/hooks/forgust").fill(to);
    await win.getByRole("button", { name: "Generate a secret" }).click();
  };
  try {
    await add(url);
    const made = await secret.inputValue();
    expect(made).toMatch(/^whsec_[A-Za-z0-9+/]{43}=$/);
    await win.getByRole("button", { name: "Add webhook" }).click();
    await expect(win).toContainText("It will not be shown again");
    await expect(win.locator(".token-box input")).toHaveValue(made);
    await page.keyboard.press("Escape");
    await expect(win).toBeVisible();
    await win.getByRole("button", { name: "Done" }).click();
    await expect(win).toHaveCount(0);

    // another secret typed over the generated one: its author has it, nothing to show
    await add(`${url}-typed`);
    await expect(secret).not.toHaveValue(made);
    await secret.fill("mine");
    await win.getByRole("button", { name: "Add webhook" }).click();
    await expect(win).toHaveCount(0);
    await expect(page.getByText(`${url}-typed`)).toBeVisible();
  } finally {
    const hooks: { id: number; url: string }[] = await api("get", `/projects/${pid}/hooks`);
    for (const h of hooks.filter((h) => h.url.startsWith(url))) await api("delete", `/projects/${pid}/hooks/${h.id}`);
  }
});

test("a webhook that lost its secret says so, and a new one turns it on", async ({ page }) => {
  const api = await apiCall(page);
  const pid = (await api("get", `/resolve?path=${P.slice(1)}`)).id;
  const url = `https://hooks.example.com/lost-${Date.now()}`;
  const hooks: { id: number; url: string }[] = await api("post", `/projects/${pid}/hooks`, { url, secret: "lost", events: ["push"] });
  const id = hooks.find((h) => h.url === url)!.id;
  // only `forgust admin forget-secrets` turns one off: the list says it did, until the new secret is saved
  let off = true;
  await page.route(`**/api/v1/projects/${pid}/hooks`, async (route) => {
    const r = await route.fetch();
    const list = await r.json();
    await route.fulfill({ response: r, json: list.map((h: { id: number }) => (h.id === id && off ? { ...h, enabled: false } : h)) });
  });
  try {
    await page.goto(`${P}/-/settings/integrations`);
    await expect(page.getByText("Off: its secret was lost")).toBeVisible();
    await page.getByRole("button", { name: "Set a new secret" }).click();
    const win = page.getByRole("dialog");
    await expect(win.getByRole("button", { name: "Save and turn on" })).toBeDisabled();
    await win.getByRole("button", { name: "Generate a secret" }).click();
    const made = await win.locator(".password-input input").inputValue();
    off = false;
    await win.getByRole("button", { name: "Save and turn on" }).click();
    await expect(win.locator(".token-box input")).toHaveValue(made);
    // shown once: only Done closes it
    await page.keyboard.press("Escape");
    await page.mouse.click(5, 5);
    await expect(win).toBeVisible();
    await win.getByRole("button", { name: "Done" }).click();
    await expect(win).toHaveCount(0);
    await expect(page.getByText("Off: its secret was lost")).toHaveCount(0);
  } finally {
    await api("delete", `/projects/${pid}/hooks/${id}`);
  }
});
