import { test, expect, csrfHeaders } from "./fixtures";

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
