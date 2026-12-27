import { E2E_URL, FakeForgustRunner } from "./forgust-runner";
import { test, expect, freshProject, P, csrfHeaders } from "./fixtures";

// A job with environment: makes an environment, listed, shown on its own page and stopped there. What
// the server counts of its deployments is in crates/forgust-server/tests/m3_merge_requests.rs; here,
// what the pages make of it.

test("an environment from a pipeline shows, and stops", async ({ page }) => {
  const csrf = await csrfHeaders(page);
  const project = await (await page.request.get(`/api/v1/resolve?path=${P.slice(1)}`)).json();
  const n = Date.now() % 1_000_000;
  const branch = `e2e-env-${n}`;
  const ci = `on: push\njobs:\n  deploy:\n    image: alpine\n    steps:\n      - run: deploy\n    environment:\n      name: e2e-review/${n}\n      url: https://review-${n}.example.com\n`;
  const r = await page.request.post(`/api/v1/projects/${project.id}/repository/commits`, {
    headers: csrf,
    data: { branch, start_branch: "main", commit_message: "an environment", actions: [{ action: "update", file_path: ".forgust/workflows/ci.yml", content: ci }] },
  });
  expect(r.ok(), await r.text()).toBeTruthy();
  try {
    await page.goto(`${P}/-/environments`);
    // in its folder (e2e-review/), open: it holds only a few
    const row = page.getByRole("region", { name: `Environment e2e-review/${n}` });
    await expect(row).toBeVisible();
    // no runner here: the deployment waits, so the URL is not known to work yet
    await expect(row.getByRole("link", { name: "Open" })).toHaveCount(0);
    // its page: the deployment from the branch
    await row.getByRole("link", { name: String(n), exact: true }).click();
    await expect(page.getByRole("heading", { name: `e2e-review/${n}`, level: 1 })).toBeVisible();
    await expect(page.getByRole("region", { name: "Deployments" }).locator(".item", { hasText: branch })).toBeVisible();
    // stopped there, once asked in the app's dialog (no stop job: at once)
    await page.getByRole("button", { name: "Stop", exact: true }).click();
    await expect(page.getByRole("alertdialog")).toContainText("no stop job");
    await page.getByRole("alertdialog").getByRole("button", { name: "Stop environment" }).click();
    await expect(page.locator(".mr-state", { hasText: "Stopped" })).toBeVisible();
    await page.goto(`${P}/-/environments/stopped`);
    await expect(page.getByRole("region", { name: `Environment e2e-review/${n}` })).toBeVisible();
  } finally {
    await page.request.delete(`/api/v1/projects/${project.id}/repository/branches/${branch}`, { headers: csrf });
  }
});

test("what runs in production, how far behind it is, and what the next deployment brings", async ({ page }) => {
  test.slow();
  const ci = "on: push\ndefaults: { image: alpine, runs-on: [e2e-envs] }\njobs:\n  deploy: { when: manual, environment: production, steps: [{ run: make deploy }] }\n";
  const { project, web, api, git, commit, remove } = await freshProject(page, "deploys", { ".forgust/workflows/ci.yml": ci });
  const { token } = await api("post", `/projects/${project.id}/runners`, { description: "e2e envs", tags: ["e2e-envs"], run_untagged: false });
  const runner = await FakeForgustRunner.start(page.request, E2E_URL, token);
  const row = page.getByRole("region", { name: "Environment production" });
  const card = page.getByRole("region", { name: "Waiting for you" });
  const deployments = page.getByRole("region", { name: "Deployments" }).locator(".deploy-row");
  try {
    // the first one waits: nothing runs there, so there is nothing to compare it with
    await page.goto(`${web}/-/environments`);
    await expect(row).toContainText(/#1 waiting/);
    await expect(row).not.toContainText("main,");
    await row.getByRole("link", { name: "production", exact: true }).click();
    await expect(card).toContainText("Deploy #1 to production");
    await expect(card).not.toContainText("What it brings");
    await card.getByRole("button", { name: "Start" }).click();
    const first = await runner.next();
    await runner.finish(first, "success");
    await expect(card).toHaveCount(0);
    await expect(page.getByRole("region", { name: "Deployed now" })).toContainText("up to date with main");

    // seven commits later the next one waits: what it brings, what breaks first, how many more and the way to all
    const before = git("rev-parse", "HEAD");
    const titles = ["feat!: another way", "feat: its colors", "feat: its sizes", "fix: its name", "fix: its number", "docs: say so", "chore: tidy up"];
    [...titles].reverse().forEach((title, i) => commit(title, { "way.txt": `${i}` }));
    const after = git("rev-parse", "HEAD");
    git("push", "-q", "origin", "main");
    const all = `${web}/-/compare/${before}...${after}`;
    await expect(card).toContainText("What it brings: 7 commits, 1 breaking");
    await expect(card.locator(".change-title > a")).toHaveText(titles.slice(0, 4));
    await expect(card.locator(".change-title > .pill")).toHaveText(["Breaking"]);
    await expect(card.getByRole("link", { name: "And more: see all 7 commits" })).toHaveAttribute("href", all);
    // the project's own page says the same
    await page.goto(web);
    await expect(card).toContainText("What it brings: 7 commits, 1 breaking");
    // the list says what runs there, not what waits for it
    await page.goto(`${web}/-/environments`);
    await expect(row).toContainText("7 commits behind main, 1 breaking");
    await expect(row).toContainText("#2 waits to be started");
    await expect(row.locator(".row-meta")).toContainText(/^#1/);
    await row.getByRole("link", { name: "7 commits behind main, 1 breaking" }).click();
    await expect(page).toHaveURL(`${web}/-/compare/${before}...main`);
    await expect(page.locator(".flow-came .flow-name")).toHaveText(titles);

    // started: it said what it would bring, and says what it brought, in place
    await page.goBack();
    await row.getByRole("link", { name: "production", exact: true }).click();
    await card.getByRole("button", { name: "Start" }).click();
    await expect(card).toHaveCount(0);
    // on its way: what runs there is still the one before
    await page.goBack();
    await expect(row).toContainText("#2 is deploying");
    await expect(row.locator(".row-meta")).toContainText(/^#1/);
    await row.getByRole("link", { name: "production", exact: true }).click();
    await runner.finish(await runner.next(), "success");
    const brought = deployments.first().getByRole("button", { name: "brought 7 commits" });
    await brought.click();
    await expect(brought).toHaveAttribute("aria-expanded", "true");
    await expect(deployments.first().locator(".change-title > a")).toHaveText(titles.slice(0, 6));
    await expect(deployments.first().getByRole("link", { name: `And more: see all 7 commits since ${before.slice(0, 8)}` })).toHaveAttribute("href", all);
    await brought.click();
    await expect(deployments.first().locator(".change-title")).toHaveCount(0);

    // the first one run again goes back
    await api("post", `/projects/${project.id}/jobs/${first.id}/retry`);
    await runner.finish(await runner.next(), "success");
    await deployments.first().getByRole("button", { name: "went back 7 commits" }).click();
    await expect(deployments.first().locator(".change-title > a")).toHaveText(titles.slice(0, 6));
    await expect(deployments.first().getByRole("link", { name: "And more: see all 7 commits", exact: true })).toHaveAttribute("href", all);
    await expect(page.getByRole("region", { name: "Deployed now" })).toContainText("7 commits behind main, 1 breaking");
  } finally {
    runner.close();
    await remove();
  }
});
