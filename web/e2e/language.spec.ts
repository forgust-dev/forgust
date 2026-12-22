import { test, expect } from "./fixtures";

test.describe("signed out", () => {
  test.use({ storageState: { cookies: [], origins: [] } });

  test("the sign-in page changes language, and keeps it", async ({ page }) => {
    await page.goto("/login");
    await expect(page.getByRole("heading", { name: "Sign in to Forgust" })).toBeVisible();
    await page.getByRole("button", { name: "Language" }).click();
    await page.getByRole("menuitemradio", { name: "Français" }).click();
    await expect(page.getByRole("heading", { name: "Se connecter à Forgust" })).toBeVisible();
    await expect(page).toHaveTitle("Se connecter · Forgust");
    await expect(page.locator("html")).toHaveAttribute("lang", "fr");

    await page.reload();
    await expect(page.getByRole("heading", { name: "Se connecter à Forgust" })).toBeVisible();
    await page.getByLabel("Nom d’utilisateur ou e-mail").fill("nobody");
    await page.getByLabel("Mot de passe", { exact: true }).fill("wrong");
    await page.getByRole("button", { name: "Se connecter", exact: true }).click();
    await expect(page.getByText("Nom d’utilisateur ou mot de passe incorrect.")).toBeVisible();

    await page.getByRole("button", { name: "Langue" }).click();
    await page.getByRole("menuitemradio", { name: "English" }).click();
    await expect(page.getByRole("heading", { name: "Sign in to Forgust" })).toBeVisible();
  });

  test.describe("in a French browser", () => {
    test.use({ locale: "fr-FR" });
    test("English stays until a language is chosen", async ({ page }) => {
      await page.goto("/login");
      await expect(page.getByRole("heading", { name: "Sign in to Forgust" })).toBeVisible();
    });
  });
});

test("the avatar's menu changes language", async ({ page }) => {
  await page.goto("/");
  await page.locator(".avatar-btn").click();
  await page.getByRole("menuitemradio", { name: "Français" }).click();
  await expect(page.getByRole("menuitem", { name: "Votre profil" })).toBeVisible();
  await page.getByRole("menuitemradio", { name: "English" }).click();
  await expect(page.getByRole("menuitem", { name: "Your profile" })).toBeVisible();
});
