import { ADMIN, test, expect, csrfHeaders } from "./fixtures";
import { granted, name as image } from "./image";

test("revoke and delete a personal access token", async ({ page }) => {
  await page.goto("/profile/tokens");
  const name = `e2e-revoke-delete-${Date.now()}`;
  const created = await page.request.post("/api/v1/user/tokens", {
    data: { name, scopes: ["read_api"] },
    headers: await csrfHeaders(page),
  });
  expect(created.status()).toBe(200);
  await page.reload();

  const row = page.locator(".item").filter({ hasText: name });
  await row.getByRole("button", { name: "Revoke", exact: true }).click();
  // taking access away asks first
  await page.getByRole("button", { name: "Revoke token", exact: true }).click();
  const inactive = page.locator("section").filter({ has: page.getByRole("heading", { name: "Inactive", exact: true }) });
  const revoked = inactive.locator(".item").filter({ hasText: name });
  await expect(revoked).toContainText("Moves to the archive");
  // a trash, its tip saying it goes before the archive; asked first too
  await expect(revoked.getByRole("button", { name: `Delete ${name}`, exact: true })).toHaveAttribute("title", "Delete now");
  await revoked.getByRole("button", { name: `Delete ${name}`, exact: true }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Delete token", exact: true }).click();
  await expect(row).toHaveCount(0);
  await page.reload();
  await expect(page.getByRole("heading", { name: "Personal access tokens" })).toBeVisible();
  await expect(row).toHaveCount(0);
});

test("a token whose last day is badly written waits for it: it is not made without one", async ({ page }) => {
  const name = `e2e-expiry-${Date.now()}`;
  await page.goto("/profile/tokens");
  const form = page.getByRole("dialog");
  await page.getByRole("button", { name: "Create a token" }).click();
  await form.getByLabel("Name").fill(name);
  const expires = form.getByRole("textbox", { name: /^Expires/ });
  const create = form.getByRole("button", { name: "Create token" });
  await expires.fill("2031-6-1");
  await create.click();
  await expect(expires).toBeFocused();
  await expect(expires).toHaveValue("2031-6-1");
  const made = async () => ((await (await page.request.get("/api/v1/user/tokens")).json()) as { id: number; name: string; expires_at: string | null }[]).filter((t) => t.name === name);
  expect(await made()).toEqual([]);
  await expires.fill("2031-06-01");
  await create.click();
  await expect(form.locator(".token-box")).toBeVisible();
  const [token] = await made();
  expect(token.expires_at).toContain("2031-06-01");
  await page.request.delete(`/api/v1/user/tokens/${token.id}`, { headers: await csrfHeaders(page) });
});

test("a new token opens git and the registry, each by scopes of its own", async ({ page }) => {
  const name = `e2e-scopes-${Date.now()}`;
  await page.goto("/profile/tokens");
  const origin = new URL(page.url()).origin;
  const form = page.getByRole("dialog");
  const scopes = () => form.getByRole("checkbox").evaluateAll((all) => all.filter((b) => (b as HTMLInputElement).checked).map((b) => b.closest("label")!.textContent!.trim()));
  /** What a new token opens of the shared project: its code, its images. */
  const opened = async (n: number, change: () => Promise<void>) => {
    await page.getByRole("button", { name: "Create a token" }).click();
    await form.getByLabel("Name").fill(`${name}-${n}`);
    await change();
    const asked = await scopes();
    await form.getByRole("button", { name: "Create token" }).click();
    await expect(form.locator(".token-box")).toBeVisible();
    const token = await form.locator(".token-box input").inputValue();
    await form.getByRole("button", { name: "Done" }).click();
    const auth = { authorization: `Basic ${Buffer.from(`${ADMIN}:${token}`).toString("base64")}` };
    const code = (await fetch(`${origin}/${image}.git/info/refs?service=git-receive-pack`, { headers: auth })).ok;
    return { asked, code, images: await granted(origin, image, ADMIN, token) };
  };
  try {
    const all = ["read_repository", "write_repository", "read_registry", "write_registry"];
    expect(await opened(1, async () => undefined)).toEqual({ asked: all, code: true, images: ["pull", "push", "delete"] });
    const without = (kind: string) => async () => {
      for (const scope of all.filter((s) => s.endsWith(kind))) await form.getByRole("checkbox", { name: scope }).uncheck();
    };
    expect(await opened(2, without("registry"))).toEqual({ asked: all.slice(0, 2), code: true, images: [] });
  } finally {
    const headers = await csrfHeaders(page);
    const made = (await (await page.request.get("/api/v1/user/tokens")).json()) as { id: number; name: string }[];
    for (const t of made.filter((t) => t.name.startsWith(name))) await page.request.delete(`/api/v1/user/tokens/${t.id}`, { headers });
  }
});
