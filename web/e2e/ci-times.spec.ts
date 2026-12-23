import { test, expect, P, at, csrfHeaders, isMobile } from "./fixtures";
import { E2E_URL, FakeForgustRunner } from "./forgust-runner";

test("where a job's time goes, step by step as it runs, and its pipeline's on one clock", async ({ page }) => {
  const csrf = await csrfHeaders(page);
  const project = await (await page.request.get(`/api/v1/resolve?path=${P.slice(1)}`)).json();
  const api = `/api/v1/projects/${project.id}`;
  const branch = `e2e-times-${Date.now() % 100000}`;
  let fake: FakeForgustRunner | null = null;
  try {
    const ci = "on: push\njobs:\n  timed:\n    image: alpine\n    runs-on: [e2e-times]\n    steps:\n      - run: make build\n      - run: make test\n";
    const c = await page.request.post(`${api}/repository/commits`, {
      headers: csrf,
      data: { branch, start_branch: "main", commit_message: "times", actions: [{ action: "update", file_path: ".forgust/workflows/ci.yml", content: ci }] },
    });
    expect(c.ok(), await c.text()).toBe(true);
    const connect = async () => {
      const runner = await (await page.request.post(`${api}/runners`, { headers: csrf, data: { description: "e2e times", tags: ["e2e-times"], run_untagged: false } })).json();
      return FakeForgustRunner.start(page.request, E2E_URL, runner.token);
    };
    fake = await connect();
    const job = await fake.next();
    const [build, test] = job.steps.slice(-2);
    const now = () => Math.floor(Date.now() / 1000);
    const start = (n: number, s: { id: string; name: string }) => {
      fake!.phase(job, "step", s.id);
      fake!.log(job, `section_start:${now()}:step_${n}_${s.id}\r\x1b[0K\x1b[36;1m${s.name}\x1b[0m\n`);
    };
    fake.phase(job, "image_pull");
    await page.goto(`${P}/-/jobs/${job.id}`);
    // on a phone the facts are a line over the log, its time's picture, that opens them
    const facts = page.getByRole("button", { name: "Runner, image and times" });
    if (isMobile(page)) {
      await expect(page.locator(".facts-bar dt", { hasText: "Runner" })).toHaveCount(0);
      await facts.click();
    } else await expect(facts).toHaveCount(0);
    const said = page.locator(".time-said");
    await expect(said).toContainText("Set up");
    // the page stays open: each step shows as it starts
    start(1, build);
    await expect(said).toContainText("Steps");
    await expect(said).toContainText("now make build");
    fake.log(job, `made\nsection_end:${now()}:step_1_${build.id}\r\x1b[0K\n`);
    start(2, test);
    await expect(said).toContainText("now make test");
    // only its log says which step failed: the runner's own words, in its section
    fake.log(job, `1 failed\n\x1b[31;1mStep \`${test.name}\` exited with code 1\x1b[0m\nsection_end:${now()}:step_2_${test.id}\r\x1b[0K\n`);
    await fake.finish(job, "failed");
    await expect(said).toContainText("failed in make test");
    // why, beside its name, and nowhere else
    await expect(page.locator(".job-pane-head")).toContainText("script failure (exit code 1)");
    await expect(page.getByText("script failure")).toHaveCount(1);
    // a part of the strip leads to its step, open, the keyboard on it
    const header = page.locator(".log-header", { hasText: "make test" });
    await header.getByRole("button").click();
    await expect(page.locator(".log-line", { hasText: "1 failed" })).toHaveCount(0);
    await page.getByRole("button", { name: /^make test, .* to its log$/ }).click();
    await expect(page.locator(".log-line", { hasText: "1 failed" })).toBeVisible();
    await expect(header.getByRole("button")).toBeFocused();

    // the pipeline's jobs on one clock, each leading to its log
    await page.getByRole("link", { name: "Timeline" }).click();
    const timeline = page.getByRole("region", { name: "Timeline" });
    await expect(timeline).toContainText("from start to end");
    // run again: its time goes on once a runner takes the job, without the while between the two
    fake.close();
    await page.request.post(`${api}/jobs/${job.id}/retry`, { headers: csrf });
    const words = timeline.locator("p");
    await expect(words).toHaveText(/^\d+s so far, 0 of 1 jobs done\.$/);
    const waits = await words.innerText();
    await page.waitForTimeout(2500);
    expect(await words.innerText()).toBe(waits);
    fake = await connect();
    const again = await fake.next();
    await expect(words).toContainText("Running for");
    await fake.finish(again, "success");
    await expect(words).toContainText("of work");
    await timeline.getByRole("link", { name: /timed/ }).click();
    await at(page, new RegExp(`^${P}/-/jobs/${again.id}$`));
  } finally {
    fake?.close();
    await page.request.delete(`${api}/repository/branches/${branch}`, { headers: csrf });
  }
});
