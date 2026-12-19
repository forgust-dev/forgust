import { test, expect } from "./fixtures";

// The import form: one project by default, several on request; each source says
// the oldest self-hosted version it imports from.

test("the import form picks its source and mode", async ({ page }) => {
  await page.goto("/import");
  const sources = page.getByRole("radiogroup", { name: "Source" });
  for (const name of ["GitLab", "GitHub", "Gitea", "Forgejo"]) await expect(sources.getByRole("radio", { name: new RegExp(name) })).toBeVisible();
  await expect(sources.getByRole("radio", { name: /GitLab/ })).toHaveAttribute("aria-checked", "true");
  await expect(sources.getByRole("radio", { name: /GitHub/ })).toContainText(/\d+\.\d+\+ \(Enterprise\)/);

  // one project by default: a project URL on another forge moves the address and source there
  const address = page.getByRole("textbox", { name: /^Address/ });
  await expect(address).toHaveValue("https://gitlab.com");
  await page.getByRole("textbox", { name: /^Project/ }).fill("https://codeberg.org/forgejo/forgejo/src/branch/forgejo");
  await expect(address).toHaveValue("https://codeberg.org");
  await expect(sources.getByRole("radio", { name: /Forgejo/ })).toHaveAttribute("aria-checked", "true");
  await expect(page.getByRole("button", { name: "Find the project" })).toBeEnabled();

  // several projects: no project field, a connect step instead
  await page.getByRole("radiogroup", { name: "What to import" }).getByRole("radio", { name: "Several projects" }).click();
  await expect(page.getByRole("textbox", { name: /^Project/ })).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Connect" })).toBeEnabled();

  // picking a source starts from its public instance
  await sources.getByRole("radio", { name: /Gitea/ }).click();
  await expect(address).toHaveValue("https://gitea.com");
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
  const step = page.locator(".steps [aria-current=step]");
  await expect(step).toContainText("Source");
  await page.getByRole("textbox", { name: /^Project/ }).fill("acme/shop");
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
