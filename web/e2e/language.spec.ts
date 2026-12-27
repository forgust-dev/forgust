import type { Locator } from "@playwright/test";
import { test, expect, apiCall, avatarList, isMobile, P } from "./fixtures";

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
    await page.getByRole("menuitemradio", { name: "Español" }).click();
    await expect(page.getByRole("heading", { name: "Iniciar sesión en Forgust" })).toBeVisible();
    await expect(page.locator("html")).toHaveAttribute("lang", "es");

    await page.getByRole("button", { name: "Idioma" }).click();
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

test("the avatar's menu says the language, and opens the list to change it", async ({ page }) => {
  await page.goto("/");
  const list = await avatarList(page, /^Language/);
  const line = page.getByRole("menuitem", { name: /^Language/ });
  await expect(line).toContainText("English");
  await expect(list.getByRole("menuitemradio", { name: "English" })).toHaveAttribute("aria-checked", "true");
  // beside the menu, or on a phone under the line; whole on the screen
  const box = async (l: Locator) => (await l.boundingBox())!;
  const [menu, row, opened] = [await box(page.getByRole("menu").first()), await box(line), await box(list)];
  if (isMobile(page)) expect(opened.y).toBeGreaterThanOrEqual(row.y + row.height);
  else expect(opened.x + opened.width).toBeLessThanOrEqual(menu.x);
  expect(opened.x).toBeGreaterThanOrEqual(0);
  await list.getByRole("menuitemradio", { name: "Français" }).click();
  await expect(page.getByRole("menu")).toHaveCount(0);
  await expect(page.getByRole("heading", { name: "Vos projets" })).toBeVisible();

  // and back, by the keyboard alone
  await page.locator(".avatar-btn").press("Enter");
  await page.keyboard.press("ArrowUp");
  await page.keyboard.press("ArrowUp");
  await expect(page.getByRole("menuitem", { name: /^Langue/ })).toBeFocused();
  await page.keyboard.press("ArrowRight");
  await expect(page.getByRole("menuitemradio").first()).toBeFocused();
  await page.keyboard.press("Home");
  await page.keyboard.press("Enter");
  await expect(page.getByRole("heading", { name: "Your projects" })).toBeVisible();
});

test.describe("in French", () => {
  test.beforeEach(({ page }) => page.addInitScript(() => localStorage.setItem("forgust.language", '"fr"')));

  test("Home speaks it, its sentences whole", async ({ page }) => {
    await page.goto("/");
    await expect(page).toHaveTitle("Accueil · Forgust");
    await expect(page.getByRole("heading", { name: "Vos projets" })).toBeVisible();
    await expect(page.locator("main")).not.toContainText(/ ago\b|Waiting for|opened by|updated |Your |No to-do/);
  });

  test("an issue speaks it, down to what happened to it", async ({ page }) => {
    const call = await apiCall(page);
    const { id } = await call("get", `/projects/${encodeURIComponent(P.slice(1))}`);
    const title = `Langue ${Date.now()}`;
    const { iid } = await call("post", `/projects/${id}/issues`, { title, description: "" });
    await call("put", `/projects/${id}/issues/${iid}`, { due_date: "2031-06-01" });
    await page.goto(`${P}/-/issues/${iid}`);
    await expect(page).toHaveTitle(`${title} · Ticket #${iid} · ${P.slice(1)} · Forgust`);
    await expect(page.locator(".tl-body", { hasText: "a fixé l’échéance au 1 juin 2031" })).toBeVisible();
    await page.getByRole("button", { name: "Fermer le ticket" }).last().click();
    await expect(page.locator(".mr-state.closed")).toHaveText("Fermé");
    await expect(page.locator(".tl-body", { hasText: "a fermé" })).toBeVisible();

    // from the menu, whose entry and the page's title are the same words
    await page.goto(`${P}/-/issues?state=closed`);
    await expect(page.locator("main h1")).toHaveText("Tickets");
    if (!isMobile(page)) await expect(page.locator("main h1")).toHaveClass("visually-hidden");
    await page.goto(`${P}/-/issues/new`);
    await expect(page.locator("main h1")).toHaveText("Nouveau ticket");
  });

  test("a merge request, a pipeline and the settings speak it, sentences whole", async ({ page }) => {
    await page.goto(`${P}/-/merge_requests/1`);
    await expect(page.locator(".mr-state")).toHaveText("Ouverte");
    await expect(page.locator("main")).not.toContainText(/ ago\b|Merge blocked|Ready to merge|opened |wants to merge/);
    await page.goto(`${P}/-/pipelines`);
    await expect(page.locator("main").getByText(/il y a|à l’instant/).first()).toBeVisible();
    await page.goto(`${P}/-/settings/ci_cd`);
    await expect(page.locator("main h1")).toHaveText("Paramètres CI/CD");
    // the menu says the page: its title is not said twice
    if (!isMobile(page)) await expect(page.locator("main h1")).toHaveClass("visually-hidden");
  });

  test("its words are asked for with the app's code, not once it runs", async ({ page }) => {
    const asked = page.waitForRequest(/\/assets\/nav-[^/]*\.js$/);
    // the code waits for them: asked for by it alone, they would never come
    await page.route(/\/assets\/index-[^/]*\.js$/, async (r) => {
      await asked;
      await r.continue();
    });
    await page.goto("/");
    await expect(page.getByRole("heading", { name: "Vos projets" })).toBeVisible();
  });

  test("its words late, English shows until they come", async ({ page }) => {
    let send = () => {};
    const late = new Promise<void>((done) => (send = done));
    // English is in the main bundle: of the files of this name, the page only asks for the French one
    await page.route(/\/assets\/nav-[^/]*\.js$/, async (r) => {
      await late;
      await r.continue();
    });
    await page.goto("/", { waitUntil: "commit" });
    await expect(page.getByRole("heading", { name: "Your projects" })).toBeVisible();
    send();
    await expect(page.getByRole("heading", { name: "Vos projets" })).toBeVisible();
  });

  test("a page's words late, it comes in English until they do", async ({ page }) => {
    let send = () => {};
    const late = new Promise<void>((done) => (send = done));
    // of the files of this name, the French one
    await page.route(/\/assets\/milestones-[^/]*\.js$/, async (route) => {
      const response = await route.fetch();
      if (/jalon/.test(await response.text())) await late;
      await route.fulfill({ response });
    });
    await page.goto(`${P}/-/milestones`, { waitUntil: "commit" });
    await expect(page.getByRole("link", { name: "New milestone" })).toBeVisible();
    send();
    await expect(page.getByRole("link", { name: "Nouveau jalon" })).toBeVisible();
  });

  test("a section's menu opens on its pages, and the page is named once", async ({ page }) => {
    test.skip(isMobile(page), "the sidebar is a desktop's");
    await page.goto("/e2e/shop");
    const side = page.locator(".sidebar");
    await side.getByRole("link", { name: "Tickets" }).click();
    await expect(page).toHaveURL(/\/-\/issues$/);
    await expect(side.getByRole("link", { name: "Jalons" })).toBeVisible();
    // the menu names the page: its own title is not said again
    await expect(page.getByRole("heading", { name: "Tickets", level: 1 })).toHaveClass(/visually-hidden/);
    await side.getByRole("link", { name: "Vue d’ensemble" }).click();
    await side.getByRole("link", { name: "Paramètres" }).click();
    await expect(side.getByRole("link", { name: "Dépôt" })).toBeVisible();

    // a page under another: the crumb says its section as the menu does
    await page.goto("/e2e/shop/-/merge_requests/1");
    const crumbs = page.getByRole("navigation", { name: "Fil d’Ariane" });
    await expect(crumbs.getByRole("link", { name: "Merge requests" })).toHaveCount(1);
    await page.goto("/e2e/shop/-/issues/new");
    await expect(crumbs.getByRole("link", { name: "Tickets" })).toHaveCount(1);
    await expect(crumbs).not.toContainText("Issues");
    // and one the menu leaves out, under the entry that opens it
    await page.goto("/e2e/shop/-/compare");
    await expect(crumbs.getByRole("link")).toHaveText("Commits");
    await expect(crumbs).toContainText("Comparer");
  });

  test("Ctrl+K finds a page by its French name, without its accents, and by its English one", async ({ page }) => {
    test.skip(isMobile(page), "no keyboard");
    await page.goto("/e2e/shop");
    await expect(page.locator(".sidebar").getByRole("link", { name: "Tickets" })).toBeVisible();
    await page.keyboard.press("Control+k");
    const box = page.getByRole("dialog", { name: "Recherche" }).locator("input");
    // as a keyboard types it
    await box.fill("vue d'en");
    await expect(page.getByRole("option", { name: "Vue d’ensemble" }).first()).toBeVisible();
    await box.fill("deploiement");
    await expect(page.getByRole("option", { name: /Déploiement/ }).first()).toBeVisible();
    await box.fill("milestones");
    await expect(page.getByRole("option", { name: /Jalons/ }).first()).toBeVisible();
  });
});
