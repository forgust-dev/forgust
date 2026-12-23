import { test, expect } from "./fixtures";

// The import form: one project by default, several on request; each source says
// the oldest self-hosted version it imports from.

test("the import form picks its source and mode", async ({ page }) => {
  await page.goto("/import");
  const sources = page.getByRole("radiogroup", { name: "Source" });
  for (const name of ["GitLab", "GitHub", "Gitea", "Forgejo"]) await expect(sources.getByRole("radio", { name: new RegExp(name) })).toBeVisible();
  await expect(sources.getByRole("radio", { name: /GitLab/ })).toHaveAttribute("aria-checked", "true");
  await expect(sources.getByRole("radio", { name: /GitHub/ })).toContainText(/\d+\.\d+\+ \(Enterprise\)/);

  // as wide as the page, but for its margins, as everywhere
  const wide = async (what: string) => (await page.locator(what).boundingBox())!.width;
  expect((await wide(".import-page")) - (await wide(".import-card"))).toBeLessThanOrEqual(48);

  // one project by default: a project URL on another forge moves the address and source there
  const address = page.getByRole("textbox", { name: /^Address/ });
  await expect(address).toHaveValue("https://gitlab.com");
  await page.getByRole("combobox", { name: /^Project/ }).fill("https://codeberg.org/forgejo/forgejo/src/branch/forgejo");
  await expect(address).toHaveValue("https://codeberg.org");
  await expect(sources.getByRole("radio", { name: /Forgejo/ })).toHaveAttribute("aria-checked", "true");
  await expect(page.getByRole("button", { name: "Find the project" })).toBeEnabled();

  // several projects: no project field, a connect step instead
  await page.getByRole("radiogroup", { name: "What to import" }).getByRole("radio", { name: "Several projects" }).click();
  await expect(page.getByRole("combobox", { name: /^Project/ })).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Connect" })).toBeEnabled();

  // picking a source starts from its public instance
  await sources.getByRole("radio", { name: /Gitea/ }).click();
  await expect(address).toHaveValue("https://gitea.com");
});

test("the project field suggests the source's projects", async ({ page }) => {
  // the sources' answers, made here
  const project = (full_path: string, description = "", visibility = "public") => ({ full_path, description, visibility });
  const asked: string[] = [];
  let refuses = false;
  await page.route("**/api/v1/imports/suggest", (r) => {
    const { source, path } = r.request().postDataJSON();
    asked.push(`${source} ${path}`);
    const answers: Record<string, { projects: ReturnType<typeof project>[]; more: boolean }> = {
      "acme/": { projects: [project("acme/api", "The API", "private"), project("acme/shop", "The online store"), project("acme/shop-app")], more: false },
      "big/": { projects: [project("big/one")], more: true },
      "big/twen": { projects: [project("big/twenty")], more: false },
      "shop front": { projects: [project("other/shop-front")], more: true },
    };
    return r.fulfill({ json: (!refuses && answers[path]) || { projects: [], more: false } });
  });
  await page.goto("/import");
  await page.getByRole("radio", { name: /GitHub/ }).click();
  const field = page.getByRole("combobox", { name: /^Project/ });
  const list = page.getByRole("option");

  // an owner's projects once its slash is typed, narrowed here as the name comes
  await field.pressSequentially("acme/", { delay: 30 });
  await expect(list).toHaveText([/^acme\/api.*The API.*Private/, /^acme\/shop.*The online store/, /^acme\/shop-app/]);
  await field.pressSequentially("shop");
  await expect(list).toHaveCount(2);
  // Enter takes the first, and does not send the form; typed whole, nothing is left to suggest
  await field.press("Enter");
  await expect(field).toHaveValue("acme/shop");
  await expect(page.locator(".steps [aria-current=step]")).toContainText("Source");
  await expect(list).toHaveCount(0);
  expect(asked).toEqual(["github acme/"]);

  // more than one list holds: by its name; without an owner: by words
  await field.fill("big/twen");
  await expect(list).toHaveText([/^big\/twenty/]);
  await field.fill("shop front");
  await expect(list).toHaveText([/^other\/shop-front/]);
  await list.first().click();
  await expect(field).toHaveValue("other/shop-front");

  // a source that refuses says nothing: no list, no error, and what is typed stays valid
  refuses = true;
  await field.fill("limited/thing");
  await expect.poll(() => asked).toContain("github limited/");
  await expect(page.locator(".suggest")).toBeHidden();
  await expect(page.locator(".alert.error")).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Find the project" })).toBeEnabled();
  // an address is taken as it is
  const before = asked.length;
  await field.fill("https://github.com/acme/shop");
  await page.waitForTimeout(500);
  expect(asked.length, "an address asks for nothing").toBe(before);
});

test("an import says its steps, from its source to its end", async ({ page }) => {
  // the answers about it, made here: nothing is asked of GitLab, nothing is imported
  const source = { id: "1", full_path: "acme/shop", name: "shop", path: "shop", description: "The online store", visibility: "private", web_url: "https://gitlab.com/acme/shop" };
  let status = "planning";
  const detail = () => ({
    id: 1,
    source: "gitlab",
    base_url: "https://gitlab.com",
    target_path: "acme",
    status,
    has_token: true,
    created_at: new Date().toISOString(),
    people: { matched: 0, unmatched: 0, unmatched_with_email: 0 },
    users: [],
    projects: [{ id: 1, source_path: "acme/shop", target_path: "shop", status: status === "planning" ? "pending" : status, report: { merge_requests: 1, issues: 12, warnings: [] }, progress: {} }],
  });
  await page.route("**/api/v1/imports/lookup", (r) => r.fulfill({ json: source }));
  await page.route(/\/api\/v1\/imports$/, (r) => r.fulfill({ json: r.request().method() === "POST" ? detail() : [] }));
  await page.route(/\/api\/v1\/imports\/1(\/\w+)?$/, (r) => {
    if (r.request().url().endsWith("/start")) status = "running";
    return r.fulfill({ json: detail() });
  });

  await page.goto("/import");
  await page.route("**/api/v1/imports/suggest", (r) => r.fulfill({ json: { projects: [], more: false } }));
  const step = page.locator(".steps [aria-current=step]");
  await expect(step).toContainText("Source");
  await page.getByRole("combobox", { name: /^Project/ }).fill("acme/shop");
  await page.getByRole("button", { name: "Find the project" }).click();
  await expect(step).toContainText("Projects");
  await page.getByRole("button", { name: "Back", exact: true }).click();
  await expect(step).toContainText("Source");
  await page.getByRole("button", { name: "Find the project" }).click();

  // its own page, the steps in the same place: the dry run, then its review
  await page.getByRole("button", { name: "Plan the import" }).click();
  await expect(step).toContainText("Review");
  await expect(page.getByText("Dry run in progress")).toBeVisible();
  status = "planned";
  await expect(page.getByText("1 merge request", { exact: true })).toBeVisible();
  await expect(page.getByRole("textbox", { name: "Path for acme/shop" })).toHaveValue("shop");
  await page.getByRole("button", { name: "Start import" }).click();

  await expect(step).toContainText("Import");
  await page.getByRole("button", { name: "Stop import" }).click();
  await expect(page.getByRole("alertdialog")).toContainText("Projects not imported yet are skipped.");
  await page.getByRole("alertdialog").getByRole("button", { name: "Cancel" }).click();
  status = "finished";
  await expect(page.locator(".import-status")).toContainText("Finished");
  await expect(page.locator(".steps .done")).toHaveCount(4);

  // one that was stopped has no next step
  status = "canceled";
  await page.reload();
  await expect(page.locator(".import-status")).toContainText("Canceled");
  await expect(page.locator(".steps")).toHaveCount(0);
});

test("the people of a big project are a sentence, their names on demand", async ({ page }) => {
  const person = (n: number, local: string | null) => ({ source_user_id: `${n}`, username: local ?? `contributor-${n}`, name: "", email: local && `${local}@example.com`, user_id: local && n, local_username: local });
  const others = Array.from({ length: 214 }, (_, i) => person(i + 10, null));
  let status = "running";
  let unmatched = 57;
  const detail = () => ({
    id: 1,
    source: "github",
    base_url: "https://github.com",
    target_path: "acme",
    status,
    has_token: false,
    created_at: new Date().toISOString(),
    people: { matched: 2, unmatched, unmatched_with_email: 3 },
    users: [person(1, "alice"), person(2, "bob")],
    projects: [{ id: 1, source_path: "acme/shop", target_path: "shop", status, report: { issues: 239, warnings: [] }, progress: {} }],
  });
  const asked: string[] = [];
  await page.route(/\/api\/v1\/imports\/1$/, (r) => r.fulfill({ json: detail() }));
  await page.route(/\/api\/v1\/imports\/1\/users/, (r) => {
    asked.push(new URL(r.request().url()).search);
    return r.fulfill({ json: others });
  });

  // while it runs, the counts alone: nothing comes and goes under the reader
  await page.goto("/import/1");
  const people = page.locator(".import-people");
  await expect(people).toContainText("2 people have an account here");
  await expect(people).toContainText("No account found here for 57 people");
  await expect(people.locator(".import-user")).toHaveCount(0);
  await expect(people.getByRole("button")).toHaveCount(0);

  // done: who has an account here; the others once asked for, as text
  unmatched = 214;
  status = "finished";
  await expect(people.locator(".import-user")).toHaveText([/@alice.*@alice/, /@bob.*@bob/]);
  await expect(people).toContainText("No account found here for 214 people: what they wrote keeps their name");
  await expect(people).toContainText("with the email they show on GitHub");
  expect(asked, "names nobody asked for").toEqual([]);
  await expect(people).not.toContainText("@contributor-10");
  await people.getByRole("button", { name: "Show their names" }).click();
  await expect(people.locator(".import-names")).toContainText("@contributor-10, @contributor-11");
  expect(asked).toEqual(["?matched=false"]);
  await people.getByRole("button", { name: "Hide their names" }).click();
  await expect(people.locator(".import-names")).toHaveCount(0);
});
