import type { Page } from "@playwright/test";
import { test, expect, P, apiCall, at, csrfHeaders, isMobile } from "./fixtures";

// A page about one thing has one head (DetailHead): its state line, its title at one size, its
// actions at the title's right in one order: the words (those that change its state first), the
// pencil, the trash.

/** The head of the page on screen: its title's size and its actions, by name, in their order. */
async function head(page: Page) {
  const h = page.locator(".detail-head");
  await expect(h.locator("h1")).toBeVisible();
  // from a page to the next the head is drawn again: one just taken away has no size
  let size = "";
  await expect.poll(async () => (size = await h.locator("h1").evaluate((e) => getComputedStyle(e).fontSize))).not.toBe("");
  const actions = await h.locator(".detail-actions > *").evaluateAll((els) => els.map((e) => e.getAttribute("aria-label") ?? (e as HTMLElement).innerText.trim()));
  return { h, size, actions };
}

/** The one title size: 34 px, 22 on a phone. */
const titleSize = (page: Page) => (isMobile(page) ? "22px" : "34px");

test("an issue and a merge request close and reopen from their head", async ({ page }) => {
  const api = await apiCall(page);
  const project = await api("get", `/resolve?path=${P.slice(1)}`);
  const issue = await api("post", `/projects/${project.id}/issues`, { title: `Head ${Date.now() % 100000}` });
  await page.goto(`${P}/-/issues/${issue.iid}`);
  const i = await head(page);
  expect(i.size).toBe(titleSize(page));
  expect(i.actions).toEqual(["Close issue", "Edit title and description"]);
  // the details panel holds no Close any more
  const aside = page.getByRole("complementary", { name: "Issue details" });
  await expect(aside).toBeVisible();
  await expect(aside.getByRole("button", { name: /^(Close|Reopen) issue$/ })).toHaveCount(0);
  await i.h.getByRole("button", { name: "Close issue" }).click();
  await expect(i.h.locator(".mr-state.closed")).toBeVisible();
  await i.h.getByRole("button", { name: "Reopen issue" }).click();
  await expect(i.h.locator(".mr-state.opened")).toBeVisible();
  await i.h.getByRole("button", { name: "Close issue" }).click();
  await expect(i.h.locator(".mr-state.closed")).toBeVisible();

  const mr = `${P}/-/merge_requests/1`;
  try {
    await page.goto(mr);
    const m = await head(page);
    expect(m.size).toBe(titleSize(page));
    expect(m.actions).toEqual(["Close merge request", "Edit title and description"]);
    // its branches come under the title, in the head
    await expect(m.h.locator(".mr-route")).toBeVisible();
    await m.h.getByRole("button", { name: "Close merge request" }).click();
    await expect(m.h.locator(".mr-state.closed")).toBeVisible();
    await m.h.getByRole("button", { name: "Reopen merge request" }).click();
    await expect(m.h.locator(".mr-state.opened")).toBeVisible();
  } finally {
    // open again, whatever happened: the suite's other specs read it
    const now = await api("get", `/projects/${project.id}/merge_requests/1`);
    if (now.state === "closed") await api("post", `/projects/${project.id}/merge_requests/1/reopen`);
  }
});

test("a milestone, a release and a runner: one head, the pencil then the trash", async ({ page }) => {
  const api = await apiCall(page);
  const project = await api("get", `/resolve?path=${P.slice(1)}`);
  const n = Date.now() % 100000;
  const milestone = await api("post", `/projects/${project.id}/milestones`, { title: `Head ${n}` });
  const tag = `head-${n}`;
  await api("post", `/projects/${project.id}/releases`, { tag_name: tag, name: `Head ${n}`, ref: "main" });
  const runner = await api("post", `/projects/${project.id}/runners`, { description: `head ${n}`, tags: [], run_untagged: true, protected_only: false, maximum_timeout_secs: null, host: false });
  try {
    await page.goto(`${P}/-/milestones/${milestone.id}`);
    const ms = await head(page);
    expect(ms.size).toBe(titleSize(page));
    expect(ms.actions).toEqual(["Close milestone", `Edit milestone Head ${n}`, `Delete milestone Head ${n}`]);
    await expect(ms.h.locator(".mr-status .mr-state")).toHaveText("Open");
    // the trash asks first, naming it
    await ms.h.getByRole("button", { name: `Delete milestone Head ${n}` }).click();
    await expect(page.getByRole("alertdialog")).toContainText(`Delete the milestone “Head ${n}”?`);
    await page.getByRole("alertdialog").getByRole("button", { name: "Cancel" }).click();

    await page.goto(`${P}/-/releases/${tag}`);
    const r = await head(page);
    expect(r.size).toBe(titleSize(page));
    expect(r.actions).toEqual([`Edit release Head ${n}`, `Delete release Head ${n}`]);
    await expect(r.h.locator(".mr-status .ref-chip")).toContainText(tag);

    // a runner, opened from its list: where it is in the top bar, as on every page
    await page.goto(`${P}/-/settings/ci_cd`);
    await page.getByRole("link", { name: new RegExp(`^#${runner.id} head ${n}`) }).click();
    await at(page, `/-/runners/${runner.id}`);
    const run = await head(page);
    expect(run.size).toBe(titleSize(page));
    expect(run.actions).toEqual(["Pause", "Reset token", `Edit runner #${runner.id}`, `Delete runner #${runner.id}`]);
    await expect(run.h.locator("h1")).toHaveText(`head ${n}`);
    await expect(run.h.locator(".mr-status")).toContainText(`#${runner.id}`);
    // no way back of its own in the page: the breadcrumbs are it
    await expect(page.locator(".list-page").getByRole("link", { name: "Runners", exact: true })).toHaveCount(0);
    if (!isMobile(page)) {
      const crumbs = page.locator(".breadcrumbs");
      await expect(crumbs).toContainText(`#${runner.id}`);
      await crumbs.getByRole("link", { name: "Runners" }).click();
      await at(page, `${P}/-/settings/ci_cd`);
      await page.goBack();
      await at(page, `/-/runners/${runner.id}`);
    }
    await run.h.getByRole("button", { name: "Pause" }).click();
    await expect(run.h.getByRole("button", { name: "Resume" })).toBeVisible();
  } finally {
    await api("delete", `/runners/${runner.id}`);
    await api("delete", `/projects/${project.id}/releases/${tag}`);
    await api("delete", `/projects/${project.id}/repository/tags/${tag}`);
    await api("delete", `/projects/${project.id}/milestones/${milestone.id}`);
  }
});

test("a pipeline, its job and an environment: one head too, the facts under it", async ({ page }) => {
  // the main branch's pipeline: its state line says what started it and when, its facts the rest
  await page.goto(`${P}/-/pipelines`);
  await page.locator(".pipeline-row").filter({ hasText: "main" }).last().locator(".row-title").click();
  await at(page, new RegExp(`^${P}/-/pipelines/\\d+$`));
  const iid = new URL(page.url()).pathname.split("/").pop();
  const p = await head(page);
  expect(p.size).toBe(titleSize(page));
  await expect(p.h.locator(".mr-status > :first-child")).toHaveClass(/status-badge/);
  await expect(p.h.locator(".mr-status")).toContainText(`#${iid}`);
  await expect(p.h.locator(".mr-status")).toContainText(/push by \w+/);
  const facts = page.locator(".facts-bar dt");
  await expect(facts.filter({ hasText: "Workflow" })).toHaveCount(1);
  await expect(facts.filter({ hasText: /^(Trigger|Created)$/ })).toHaveCount(0);
  const title = await p.h.locator("h1").innerText();
  // a job's page: its pipeline's head
  await page.getByRole("list", { name: "Pipeline graph" }).getByRole("link", { name: "build" }).click();
  await at(page, new RegExp(`^${P}/-/jobs/\\d+$`));
  const j = await head(page);
  expect(j.size).toBe(titleSize(page));
  await expect(j.h.locator("h1")).toHaveText(title);

  // an environment: Stop first, then Open; once stopped, the trash, which asks first
  const csrf = await csrfHeaders(page);
  const api = await apiCall(page);
  const project = await api("get", `/resolve?path=${P.slice(1)}`);
  const n = Date.now() % 1_000_000;
  const branch = `e2e-head-${n}`;
  const ci = `on: push\njobs:\n  deploy:\n    image: alpine\n    steps:\n      - run: deploy\n    environment:\n      name: e2e-head/${n}\n      url: https://head-${n}.example.com\n`;
  await api("post", `/projects/${project.id}/repository/commits`, {
    branch,
    start_branch: "main",
    commit_message: "an environment",
    actions: [{ action: "update", file_path: ".forgust/workflows/ci.yml", content: ci }],
  });
  try {
    await page.goto(`${P}/-/environments`);
    const row = page.getByRole("region", { name: `Environment e2e-head/${n}` });
    await row.getByRole("link", { name: `e2e-head/${n}`, exact: true }).click();
    const e = await head(page);
    expect(e.size).toBe(titleSize(page));
    expect(e.actions[0]).toBe("Stop environment");
    await e.h.getByRole("button", { name: "Stop environment" }).click();
    await page.getByRole("alertdialog").getByRole("button", { name: "Stop environment" }).click();
    await expect(e.h.locator(".mr-state", { hasText: "Stopped" })).toBeVisible();
    await e.h.getByRole("button", { name: `Delete environment e2e-head/${n}` }).click();
    await expect(page.getByRole("alertdialog")).toContainText(`Delete the environment e2e-head/${n}?`);
    await page.getByRole("alertdialog").getByRole("button", { name: "Delete environment" }).click();
    await at(page, `${P}/-/environments/stopped`);
  } finally {
    await page.request.delete(`/api/v1/projects/${project.id}/repository/branches/${branch}`, { headers: csrf });
  }
});
