import { test, expect, P, SEED, at, isMobile } from "./fixtures";

test("pipelines list, graph and a job log with sections", async ({ page }) => {
  await page.goto(`${P}/-/pipelines`);
  const row = page.locator(".pipeline-row").filter({ hasText: "main" }).last();
  await expect(row).toBeVisible();
  await row.locator(".status-badge").click();
  await at(page, new RegExp(`^${P}/-/pipelines/\\d+$`));
  const graph = page.getByRole("list", { name: "Pipeline graph" });
  await expect(graph.locator(".job-card", { hasText: "build" })).toBeVisible();
  await expect(graph.locator(".job-card", { hasText: "build" }).getByRole("img", { name: "passed" })).toBeVisible();
  await expect(graph.locator(".job-card", { hasText: "test" }).getByRole("img", { name: "pending" })).toBeVisible();

  await graph.getByRole("link", { name: "build" }).click();
  await at(page, new RegExp(`^${P}/-/jobs/\\d+$`));
  await expect(page.locator(".log-header", { hasText: "Executing \"step_script\"" })).toBeVisible();
  await expect(page.locator(".log-line", { hasText: "Compiling shop" })).toBeVisible();
  // colors come through as styles, not escape codes
  await expect(page.locator(".log-body")).not.toContainText("[32;1m");
  await expect(page.locator(".log-header", { hasText: "Preparing environment" }).locator(".log-dur")).toHaveText("2s");
  // collapse a section
  await page.locator(".log-header", { hasText: "step_script" }).getByRole("button").click();
  await expect(page.locator(".log-line", { hasText: "Compiling shop" })).toHaveCount(0);
  await expect(page.locator(".log-line", { hasText: "Job succeeded" })).toBeVisible();
});

test("what runs counts its time by itself", async ({ page }) => {
  // the last one on main, as if it had started 83 seconds ago; the answer itself never changes
  const started_at = new Date(Date.now() - 83_000).toISOString();
  const running = { status: "running", started_at, finished_at: null, duration: 83 };
  await page.route(/\/api\/v1\/projects\/\d+\/pipelines\/\d+$/, async (route) => {
    const response = await route.fetch();
    const p = await response.json();
    await route.fulfill({ response, json: { ...p, ...running, jobs: p.jobs.map((j: { name: string }) => (j.name === "build" ? { ...j, ...running } : j)) } });
  });
  await page.goto(`${P}/-/pipelines`);
  await page.locator(".pipeline-row").filter({ hasText: "main" }).last().locator(".status-badge").click();
  const took = page.locator(".facts-bar > div", { has: page.locator("dt", { hasText: /^Duration$/ }) }).locator("dd");
  await expect(took).toHaveText(/1m (2[3-9]|[3-5]\d)s$/);
  const first = await took.innerText();
  await expect(took).not.toHaveText(first);
  await expect(page.locator(".job-card", { hasText: "build" })).toContainText(/1m \d+s/);
});

test("a pipeline leads to its merge request, a job sits under its pipeline", async ({ page }) => {
  await page.goto(`${P}/-/pipelines`);
  const row = page.locator(".pipeline-row").filter({ has: page.getByRole("link", { name: SEED.feature, exact: true }) });
  await row.first().locator(".status-badge").click();
  await at(page, new RegExp(`^${P}/-/pipelines/\\d+$`));
  const iid = new URL(page.url()).pathname.split("/").pop();
  // a job's crumbs: its pipeline, then its name
  await page.getByRole("list", { name: "Pipeline graph" }).getByRole("link", { name: "build" }).click();
  await at(page, new RegExp(`^${P}/-/jobs/\\d+$`));
  if (!isMobile(page)) {
    await expect(page.locator(".breadcrumbs").getByRole("link", { name: `#${iid}`, exact: true })).toBeVisible();
    await expect(page.locator(".breadcrumbs")).toContainText("build");
  }
  // the branch's open merge request, from the pipeline's head (the job's too)
  await page.getByRole("link", { name: /^Merge request !\d+: Checkout with discounts$/ }).click();
  await at(page, new RegExp(`^${P}/-/merge_requests/\\d+$`));
  await expect(page.getByRole("heading", { name: /Checkout with discounts/ })).toBeVisible();
});

test("run a pipeline, in a window over the list", async ({ page }) => {
  const run = page.getByRole("dialog", { name: "Run pipeline" });
  await page.goto(`${P}/-/pipelines`);
  const status = page.getByRole("navigation", { name: "Status" }).getByRole("button", { name: "Canceled" });
  await status.click();
  await page.getByRole("link", { name: "Run pipeline" }).first().click();
  await expect(run).toBeVisible();
  await at(page, new RegExp(`^${P}/-/pipelines/new$`));
  // closed, the list is as it was, what it was filtered by too
  await run.getByRole("button", { name: "Cancel" }).click();
  await expect(run).toHaveCount(0);
  await at(page, new RegExp(`^${P}/-/pipelines$`));
  await expect(status).toHaveAttribute("aria-pressed", "true");

  // by its address, for a branch: closed, the list
  await page.goto(`${P}/-/pipelines/new?ref=${encodeURIComponent(SEED.feature)}`);
  await expect(run.getByRole("combobox")).toContainText(SEED.feature);
  await page.keyboard.press("Escape");
  await expect(run).toHaveCount(0);
  await at(page, new RegExp(`^${P}/-/pipelines$`));

  await page.getByRole("link", { name: "Run pipeline" }).first().click();
  await run.getByRole("button", { name: "Add variable" }).click();
  await run.getByLabel("Variable name").fill("E2E");
  await run.getByLabel("Variable value").fill("1");
  await run.getByRole("button", { name: "Run pipeline" }).click();
  await at(page, new RegExp(`^${P}/-/pipelines/\\d+$`));
  await expect(page.locator(".status-badge").first()).toContainText("Pending");
  // cancel it again
  await page.getByRole("button", { name: "Cancel", exact: true }).click();
  await expect(page.locator(".status-badge").first()).toContainText("Canceled");
  // Back is the list, not the window that is done
  await page.goBack();
  await at(page, new RegExp(`^${P}/-/pipelines$`));
  await expect(run).toHaveCount(0);
});

test("CI/CD settings: runner token, variables", async ({ page }) => {
  await page.goto(`${P}/-/settings/ci_cd`);
  await expect(page.getByText("e2e fake runner")).toBeVisible();
  await page.getByRole("button", { name: "Add a runner" }).click();
  const runner = page.getByRole("dialog", { name: "Add a runner" });
  await runner.getByPlaceholder("e.g. docker on build-01").fill("from the UI");
  await runner.getByPlaceholder("docker, linux").fill("e2e");
  await runner.getByRole("button", { name: "Create runner" }).click();
  // its token, shown once, in the window until Done
  const created = page.getByRole("dialog", { name: "Runner created" });
  await expect(created.getByText("Copy this token now", { exact: false })).toBeVisible();
  // the commands for a Forgust runner, with the token; no other kind of runner offered
  await expect(created.locator("pre code")).toContainText("forgust-runner");
  await expect(created.locator("pre code")).toContainText("register --url");
  await expect(created.locator("pre code")).toContainText("fgrt-");
  await expect(created).not.toContainText("gitlab-runner");
  await created.getByRole("button", { name: "Done" }).click();
  await expect(created).toHaveCount(0);

  const key = `E2E_${Date.now() % 100000}`;
  await page.getByRole("button", { name: "Add a variable" }).click();
  const variable = page.getByRole("dialog", { name: "Add a variable" });
  await variable.getByLabel("Key", { exact: true }).fill(key);
  await variable.getByLabel("Value", { exact: true }).fill("super-secret-value");
  await variable.getByRole("checkbox", { name: /Masked/ }).check();
  await variable.getByRole("button", { name: "Add variable" }).click();
  const item = page.locator(".item", { hasText: key });
  await expect(item).toContainText("masked");
  await expect(item).not.toContainText("super-secret-value");
  await item.getByRole("button", { name: `Delete ${key}` }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Delete variable" }).click();
  await expect(page.locator(".item", { hasText: key })).toHaveCount(0);
});

test("commit list shows pipeline status", async ({ page }) => {
  await page.goto(`${P}/-/commits/main`);
  await expect(page.locator(".commit-row").first().locator(".st")).toBeVisible();
});

test("schedules", async ({ page }) => {
  test.skip(isMobile(page), "the form is the same on mobile");
  await page.goto(`${P}/-/pipeline_schedules`);
  await page.getByRole("button", { name: "Add a schedule" }).click();
  await page.getByPlaceholder("Nightly build").fill("Nightly e2e");
  // when, asked as a sentence: every weekday, at the 03:00 a new schedule starts with
  await page.getByRole("combobox", { name: "Repeat" }).click();
  await page.getByRole("option", { name: /^Every weekday/ }).click();
  await expect(page.getByText("Runs every weekday at 03:00")).toBeVisible();
  await page.getByRole("button", { name: "Save schedule" }).click();
  // a row, in words; its cron line in the sentence's title
  const row = page.getByRole("article", { name: "Schedule Nightly e2e" }).first();
  await expect(row).toContainText("Every weekday at 03:00");
  await expect(row.locator(".sched-sentence")).toHaveAttribute("title", "cron: 0 3 * * 1-5");
  await row.getByRole("button", { name: "Delete schedule" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Delete schedule" }).click();
  await expect(page.getByRole("article", { name: "Schedule Nightly e2e" })).toHaveCount(0);
});
