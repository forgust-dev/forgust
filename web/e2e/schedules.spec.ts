import { test, expect, at, freshProject, isMobile } from "./fixtures";

const byHand = "name: Nightly\non: manual\ndefaults: { image: alpine }\njobs:\n  t: { steps: [{ run: make }] }\n";
const ownTimes = "name: Own times\non: { schedule: [{ cron: '15 4 * * *', timezone: Asia/Tokyo }] }\ndefaults: { image: alpine }\njobs:\n  t: { steps: [{ run: make }] }\n";

test("a first schedule: from a time that is ready, then its days, and what stops it", async ({ page }) => {
  const { project, web, api, remove } = await freshProject(page, "schedules", { "README.md": "# Schedules\n" });
  const commit = (path: string, content: string) =>
    api("post", `/projects/${project.id}/repository/commits`, { branch: "main", commit_message: path, actions: [{ action: "create", file_path: path, content }] });
  try {
    // nothing here could run on its own: why, not a form that cannot be sent
    await page.goto(`${web}/-/pipeline_schedules`);
    await expect(page.getByRole("heading", { name: "Nothing runs on its own yet" })).toBeVisible();
    await expect(page.getByText("main has none: add manual to a workflow's on:")).toBeVisible();
    await expect(page.getByRole("button", { name: "Every Monday" })).toHaveCount(0);

    await commit(".forgust/workflows/nightly.yml", byHand);
    await page.reload();
    await page.getByRole("button", { name: /^Every Monday at 06:00/ }).click();
    const win = page.getByRole("dialog");
    await expect(win.getByText("Runs every Monday at 06:00")).toBeVisible();
    await win.getByRole("button", { name: "Add schedule" }).click();
    // without a name, it goes by when it runs
    const row = page.getByRole("article", { name: "Schedule Every Monday at 06:00" });
    await expect(row.getByRole("heading")).toHaveText("Every Monday at 06:00");
    await expect(row).toContainText("runs nightly.yml");
    // a Monday among the days to come, or today with it past and the next one a week away
    const days = row.getByRole("list", { name: "Last 7 days, today and the next 6" });
    await expect(days.locator("li")).toHaveCount(14);
    await expect(days.getByRole("link")).toHaveCount(0);

    // run now: today says it, and leads to its pipeline
    await row.getByRole("button", { name: "Actions for Every Monday at 06:00" }).click();
    await page.getByRole("menuitem", { name: "Run now" }).click();
    const ran = days.locator("li.today").getByRole("link");
    await expect(ran).toHaveAccessibleName(/^Today, \d\d:\d\d: \w+/);
    await ran.click();
    await at(page, new RegExp(`^${web}/-/pipelines/\\d+$`));

    // its own times, in a workflow: when next for the reader, wherever they are; nothing to change here
    await commit(".forgust/workflows/own.yml", ownTimes);
    await page.goto(`${web}/-/pipeline_schedules`);
    const own = page.getByRole("article", { name: "Schedule Own times" });
    await expect(own).toContainText("Every day at 04:15");
    await expect(own).toContainText("Asia/Tokyo time");
    await expect(own).toContainText("from own.yml");
    await expect(own.locator(".sched-next")).toContainText(/(Today|Tomorrow) \d\d:15/);
    await own.getByRole("button", { name: "Actions for Own times" }).click();
    await expect(page.getByRole("menuitem")).toHaveText(["Run now"]);
    await page.keyboard.press("Escape");

    // its branch gone, one starts nothing: said, and nothing planned
    await api("post", `/projects/${project.id}/repository/branches`, { branch: "topic", ref: "main" });
    await api("post", `/projects/${project.id}/pipeline_schedules`, { description: "Topic", ref: "topic", cron: "0 * * * *" });
    const topic = page.getByRole("article", { name: "Schedule Topic" });
    await page.reload();
    await expect(topic.getByRole("img", { name: /24 runs to come$/ })).toHaveCount(6);
    await api("delete", `/projects/${project.id}/repository/branches/topic`);
    await page.reload();
    await expect(topic).toContainText("topic is gone: nothing runs until you choose another branch.");
    await expect(topic.locator(".sched-next")).toHaveText("Not planned");
    await expect(topic.getByRole("img", { name: /to come$/ })).toHaveCount(0);
    // nothing to run now either; it can be paused, and then only sent to another branch, or deleted
    const actions = async (...names: string[]) => {
      await topic.getByRole("button", { name: "Actions for Topic" }).click();
      await expect(page.getByRole("menuitem")).toHaveText(names);
    };
    await actions("Pause", "Edit", "Delete");
    await page.getByRole("menuitem", { name: "Pause" }).click();
    await expect(topic).toContainText("Paused");
    await actions("Edit", "Delete");
  } finally {
    await remove();
  }
});

test("a schedule's days say how it went, and how it fails", async ({ page }) => {
  const { project, web, api, remove } = await freshProject(page, "schedule-days", { ".forgust/workflows/nightly.yml": byHand });
  const base = `/projects/${project.id}/pipeline_schedules`;
  try {
    for (const [description, cron, active] of [["Hourly", "0 * * * *", true], ["Checks", "0 3 * * *", true], ["Yearly", "0 9 1 1 *", true], ["Asleep", "0 3 * * *", false]] as const)
      await api("post", base, { description, ref: "main", cron, active });
    // the days before today, as if they had run
    type Row = { description: string; weeks: { days: Record<string, unknown>[]; last: unknown; failing: unknown } };
    await page.route(/\/pipeline_schedules\?tz=/, async (route) => {
      const response = await route.fetch();
      const list = (await response.json()) as Row[];
      const run = (status: string, pipeline_iid = 7) => ({ status, pipeline_iid, ran_at: new Date(Date.now() - 86_400_000).toISOString() });
      for (const { description, weeks } of list) {
        const [, , , three, two, one] = weeks.days.slice(1);
        if (description === "Hourly") {
          Object.assign(three, { runs: 24, failed: 0, last: run("success") });
          Object.assign(two, { runs: 24, failed: 1, last: run("success") });
          Object.assign(one, { runs: 288, failed: 3, last: run("failed", 9) });
        }
        if (description === "Checks") Object.assign(one, { runs: 1, failed: 1, last: run("failed", 8) });
        if (description === "Checks" || description === "Asleep") weeks.failing = { times: 2, pipeline_iid: 8, job_id: 5, job: "checkout.spec", more: 1 };
        if (description === "Yearly") weeks.last = { ...run("success", 3), ran_at: "2026-01-01T09:00:00Z" };
      }
      await route.fulfill({ response, json: list });
    });
    await page.goto(`${web}/-/pipeline_schedules`);
    const row = (name: string) => page.getByRole("article", { name: `Schedule ${name}` });
    // several a day: how many, in the tone of the last one, amber when an earlier one failed
    const past = row("Hourly").locator(".sched-days").getByRole("link");
    await expect(past).toHaveText(["24", "24", "99+"]);
    for (const [n, says, tone] of [[0, /: 24 runs, none failed$/, "st-success"], [1, /: 24 runs, 1 failed$/, "st-warn"], [2, /: 288 runs, 3 failed$/, "st-failed"]] as const) {
      await expect(past.nth(n)).toHaveAccessibleName(says);
      await expect(past.nth(n).locator("span").first()).toHaveClass(new RegExp(tone));
    }
    await expect(past.nth(2)).toHaveAttribute("href", `${web}/-/pipelines/9`);
    // it fails: how many times in a row, and which job; paused, it asks for nothing
    await expect(row("Checks")).toContainText("Failed the last 2 times: checkout.spec +1");
    await expect(row("Checks").getByRole("link", { name: "checkout.spec" })).toHaveAttribute("href", `${web}/-/jobs/5`);
    await expect(row("Asleep")).not.toContainText("Failed");
    await expect(row("Asleep").locator(".sched-next")).toHaveText("Not planned");
    // one that runs seldom says its last run
    await expect(row("Yearly").getByRole("link", { name: /last run/ })).toHaveAttribute("href", `${web}/-/pipelines/3`);
    // the days' names stay in sight, each over its column, whatever the room
    const [head, cell] = [page.locator(".sched-head .today"), row("Checks").locator("li.today")];
    const [a, b] = [(await head.boundingBox())!, (await cell.boundingBox())!];
    expect(Math.abs(a.x - b.x) + Math.abs(a.width - b.width)).toBeLessThan(1);
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(page.viewportSize()!.width);
    if (isMobile(page)) {
      await row("Asleep").scrollIntoViewIfNeeded();
      await page.evaluate(() => window.scrollTo(0, document.body.scrollHeight));
      await expect(head).toBeInViewport();
    }
  } finally {
    await remove();
  }
});
