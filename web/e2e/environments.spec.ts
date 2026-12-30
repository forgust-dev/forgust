import type { Page } from "@playwright/test";
import { E2E_URL, FakeForgustRunner } from "./forgust-runner";
import { test, expect, freshProject, P, csrfHeaders } from "./fixtures";

// A job with environment: makes an environment, listed, shown on its own page and stopped there. What
// the server counts of its deployments is in crates/forgust-server/tests/m3_merge_requests.rs; here,
// what the pages make of it.

/** What ran in the last two weeks, as if each had been deployed two days after the one before, and not all today. */
const twoDaysApart = (page: Page) =>
  page.route("**/environments/recent", async (route) => {
    const response = await route.fetch();
    const ran: { at: string }[] = await response.json();
    const at = (i: number) => new Date(Date.now() - (ran.length - i) * 2 * 86_400_000).toISOString();
    await route.fulfill({ response, json: ran.map((d, i) => ({ ...d, at: at(i) })) });
  });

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
    // a review app: it shows a branch, not a step to production
    const row = page.getByRole("region", { name: "Review apps" }).getByRole("region", { name: `Environment e2e-review/${n}` });
    await expect(row).toContainText("queued");
    // no runner here: the deployment waits, so the URL is not known to work yet
    await expect(row.getByRole("link", { name: "Open" })).toHaveCount(0);
    // its page: the deployment from the branch
    await row.getByRole("link", { name: `e2e-review/${n}`, exact: true }).click();
    await expect(page.getByRole("heading", { name: `e2e-review/${n}`, level: 1 })).toBeVisible();
    await expect(page.getByRole("region", { name: "Deployments" }).locator(".item", { hasText: branch })).toBeVisible();
    // stopped there, once asked in the app's dialog (no stop job: at once)
    await page.getByRole("button", { name: "Stop environment" }).click();
    await expect(page.getByRole("alertdialog")).toContainText("no stop job");
    await page.getByRole("alertdialog").getByRole("button", { name: "Stop environment" }).click();
    await expect(page.locator(".mr-state", { hasText: "Stopped" })).toBeVisible();
    await page.goto(`${P}/-/environments/stopped`);
    await expect(page.getByRole("region", { name: `Environment e2e-review/${n}` })).toBeVisible();
  } finally {
    await page.request.delete(`/api/v1/projects/${project.id}/repository/branches/${branch}`, { headers: csrf });
  }
});

test("what runs in production, what the next deployment brings, and the way back", async ({ page }) => {
  test.slow();
  const ci = "on: push\ndefaults: { image: alpine, runs-on: [e2e-envs] }\njobs:\n  deploy: { when: manual, environment: production, steps: [{ run: make deploy }] }\n";
  const { project, web, api, git, commit, remove } = await freshProject(page, "deploys", { ".forgust/workflows/ci.yml": ci });
  const { token } = await api("post", `/projects/${project.id}/runners`, { description: "e2e envs", tags: ["e2e-envs"], run_untagged: false });
  const runner = await FakeForgustRunner.start(page.request, E2E_URL, token);
  const place = page.getByRole("region", { name: "Environment production" });
  const card = page.getByRole("region", { name: "Waiting for you" });
  const deployments = page.getByRole("region", { name: "Deployments" }).locator(".deploy-row");
  const asked = page.getByRole("alertdialog");
  try {
    // the first one waits: nothing runs there, so there is nothing to compare it with
    const before = git("rev-parse", "HEAD");
    const [first, second] = [before.slice(0, 8), () => git("rev-parse", "HEAD").slice(0, 8)];
    await page.goto(`${web}/-/environments`);
    await expect(place).toContainText("Nothing runs there yet");
    await expect(place).toContainText(`${first} waits to be deployed`);
    await expect(place).not.toContainText("behind main");
    await expect(page.getByRole("region", { name: "The last two weeks" })).toHaveCount(0);
    await place.getByRole("link", { name: "production", exact: true }).click();
    await expect(card).toContainText(`Deploy ${first} to production`);
    await expect(card).not.toContainText("What it brings");
    // it takes nothing away, and its job asks nothing: it starts at once
    await card.getByRole("button", { name: "Deploy" }).click();
    await runner.finish(await runner.next(), "success");
    await expect(card).toHaveCount(0);
    await expect(page.locator(".detail-head")).toContainText("up to date with main");
    await expect(deployments).toHaveCount(1);
    await expect(deployments.first()).toContainText("The first deployment here");

    // seven commits later the next one waits: what it brings, what breaks first, how many more and the way to all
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
    // the list says what runs there, then what waits for it
    await page.goto(`${web}/-/environments`);
    await expect(page.getByRole("region", { name: "main", exact: true })).toContainText(titles[0]);
    await expect(place.locator(".env-runs")).toContainText(first);
    await expect(place).toContainText(`${second()} waits to be deployed`);
    await expect(place.getByRole("link", { name: "7 commits, 1 breaking" })).toHaveAttribute("href", all);
    await place.getByRole("link", { name: "7 commits behind main, 1 breaking" }).click();
    await expect(page).toHaveURL(`${web}/-/compare/${before}...main`);
    await expect(page.locator(".flow-came .flow-name")).toHaveText(titles);

    // started from there: on its way, what runs is still the one before
    await page.goBack();
    await place.getByRole("button", { name: "Deploy" }).click();
    await expect(place).toContainText(`${second()} is deploying`);
    await expect(place.locator(".env-runs")).toContainText(first);
    await place.getByRole("link", { name: "production", exact: true }).click();
    await runner.finish(await runner.next(), "success");
    // it said what it would bring, and says what it brought, in place
    const brought = deployments.first().getByRole("button", { name: "7 commits" });
    await expect(deployments.first().locator(".deploy-says")).toHaveText("another wayits colors");
    await brought.click();
    await expect(brought).toHaveAttribute("aria-expanded", "true");
    await expect(deployments.first().locator(".change-title > a")).toHaveText(titles.slice(0, 6));
    await expect(deployments.first().getByRole("link", { name: `And more: see all 7 commits since ${first}` })).toHaveAttribute("href", all);
    await brought.click();
    await expect(deployments.first().locator(".change-title")).toHaveCount(0);

    // back to the first one: what goes is said before
    await deployments.nth(1).getByRole("button", { name: "Roll back to it" }).click();
    await expect(asked).toContainText(`Roll back production to ${first}?`);
    await expect(asked).toContainText("7 commits will no longer be in production, but stay in the repository:");
    await expect(asked.locator(".change-title > a")).toHaveText(titles.slice(0, 3));
    await expect(asked.getByRole("link", { name: "And more: see all 7 commits", exact: true })).toHaveAttribute("href", all);
    await asked.getByRole("button", { name: "Cancel" }).click();
    await expect(deployments).toHaveCount(2);
    await deployments.nth(1).getByRole("button", { name: "Roll back to it" }).click();
    await asked.getByRole("button", { name: `Roll back to ${first}` }).click();
    // one at a time
    await expect(deployments).toHaveCount(3);
    await runner.finish(await runner.next(), "success");
    await expect(deployments.first()).toContainText(`A roll back from ${second()}`);
    await deployments.first().getByRole("button", { name: "went back 7 commits" }).click();
    await expect(deployments.first().locator(".change-title > a")).toHaveText(titles.slice(0, 6));
    await expect(deployments.first().getByRole("link", { name: "And more: see all 7 commits", exact: true })).toHaveAttribute("href", all);
    await expect(page.locator(".detail-head")).toContainText("7 commits behind main, 1 breaking");
    // the one it took away may come back: it is what production would get, said the other way
    await deployments.nth(1).getByRole("button", { name: "Deploy it again" }).click();
    await expect(asked).toContainText(`Deploy ${second()} to production again?`);
    await expect(asked).toContainText("This brings 7 commits to production:");
    await asked.getByRole("button", { name: "Cancel" }).click();

    // the last weeks: what ran there, in order, each leading to its deployment
    await twoDaysApart(page);
    await page.goto(`${web}/-/environments`);
    const weeks = page.getByRole("region", { name: "The last two weeks" });
    await expect(weeks.locator(".env-ran")).toHaveCount(3);
    await weeks.getByRole("link", { name: new RegExp(`^${first}, since`) }).click();
    await expect(page).toHaveURL(/#deployment-3$/);
    await expect(deployments.first()).toHaveClass(/named/);

    // one that waits is still to come while what ran before it comes back
    const came = second();
    commit("feat: a third way", { "way.txt": "third" });
    git("push", "-q", "origin", "main");
    const third = deployments.filter({ hasText: second() });
    await expect(card).toContainText(`Deploy ${second()} to production`);
    await deployments.getByRole("button", { name: "Deploy it again" }).click();
    await asked.getByRole("button", { name: `Deploy ${came} again` }).click();
    await runner.finish(await runner.next(), "success");
    await expect(deployments.first()).toContainText(came);
    await expect(third).toContainText("waits to be deployed");
    await expect(third.getByRole("button", { name: "Deploy", exact: true })).toBeVisible();
    // another one went through since: it never ran
    commit("feat: a fourth way", { "way.txt": "fourth" });
    git("push", "-q", "origin", "main");
    await expect(card).toContainText(`Deploy ${second()} to production`);
    await card.getByRole("button", { name: "Deploy" }).click();
    await runner.finish(await runner.next(), "success");
    await expect(card).toHaveCount(0);
    await expect(third).toHaveCount(0);
    await page.getByRole("button", { name: "1 other deployment that never ran" }).click();
    await expect(third).toContainText("waits to be deployed");
  } finally {
    runner.close();
    await remove();
  }
});

test("the way to production: where what waits runs already, and one card that asks for it", async ({ page }) => {
  test.slow();
  const job = (name: string, more = "") => `  ${name}: { environment: ${name}, steps: [{ run: make deploy }]${more} }\n`;
  const ci = `on: { push: { branches: [main] } }\ndefaults: { image: alpine, runs-on: [e2e-way] }\njobs:\n${job("staging")}${job("production", ", when: manual, needs: [staging]")}`;
  const { project, web, api, git, commit, remove } = await freshProject(page, "way", { ".forgust/workflows/ci.yml": ci });
  const { token } = await api("post", `/projects/${project.id}/runners`, { description: "e2e way", tags: ["e2e-way"], run_untagged: false });
  const runner = await FakeForgustRunner.start(page.request, E2E_URL, token);
  const [staging, production] = ["staging", "production"].map((name) => page.getByRole("region", { name: `Environment ${name}` }));
  try {
    const sha = git("rev-parse", "HEAD").slice(0, 8);
    await page.goto(`${web}/-/environments`);
    // from the branch to production, one after the other
    await expect(page.locator(".env-way h2")).toHaveText(["main", "staging", "production"]);
    await expect(staging).toContainText(`${sha} is deploying`);
    await runner.finish(await runner.next(), "success");
    await expect(staging).toContainText("up to date with main");
    await expect(production).toContainText(`${sha} waits to be deployed`);
    await expect(production).toContainText(/Deployed to staging today \d\d:\d\d/);
    await production.getByRole("button", { name: "Deploy" }).click();
    await runner.finish(await runner.next(), "success");
    await expect(production).toContainText("up to date with main");
    await expect(production.getByRole("button", { name: "Deploy" })).toHaveCount(0);
    // nothing ran there before today; then, a lane each, production first
    await expect(page.getByRole("region", { name: "The last two weeks" })).toHaveCount(0);
    await twoDaysApart(page);
    await page.reload();
    await expect(page.locator(".env-lane-name")).toHaveText(["production", "staging"]);

    // a release says who runs it, and where a newer version took its place, while its page is open
    await api("post", `/projects/${project.id}/releases`, { tag_name: "v1.0.0", ref: "main", name: "The first one" });
    await page.goto(`${web}/-/releases/v1.0.0`);
    const places = page.getByRole("region", { name: "Deployed to" }).getByRole("listitem");
    await expect(places).toHaveText([/^staging ?live since today \d\d:\d\d$/, /^production ?live since today \d\d:\d\d$/]);
    commit("feat: a second way", { "way.txt": "second" });
    git("push", "-q", "origin", "main");
    await runner.finish(await runner.next(), "success");
    await expect(places).toHaveText([/^staging ?today \d\d:\d\d, replaced since$/, /^production ?live since today \d\d:\d\d$/]);

    // over the last weeks, what waits is an icon, which says it in its tip
    await page.goto(`${web}/-/environments`);
    await expect(page.locator(".env-lane-next")).toHaveAccessibleName(`${git("rev-parse", "HEAD").slice(0, 8)} waits to be deployed`);
  } finally {
    runner.close();
    await remove();
  }
});
