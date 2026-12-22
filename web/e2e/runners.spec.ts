import { test, expect, P, apiCall } from "./fixtures";
import { E2E_URL, FakeForgustRunner } from "./forgust-runner";

const GB = 1024 ** 3;

test("a runner's page: its machine, its caches, the job it runs, and what to look at", async ({ page }) => {
  const call = await apiCall(page);
  const project = await call("get", `/resolve?path=${P.slice(1)}`);
  const tag = `e2e-page-${Date.now() % 100000}`;
  const runner = await call("post", `/projects/${project.id}/runners`, { description: tag, tags: [tag], run_untagged: false });
  const part = (bytes: number, entries: number) => ({ bytes, entries });
  const fake = await FakeForgustRunner.start(page.request, E2E_URL, runner.token, {
    limits: { cpu_millis: 1500, memory_bytes: 32 * GB },
    host: {
      cpus: 8,
      cpu_percent: 34,
      memory_bytes: 16 * GB,
      memory_used_bytes: 4 * GB,
      disks: [
        { holds: ["jobs"], total_bytes: 200 * GB, free_bytes: 5 * GB },
        { holds: ["caches"], total_bytes: 100 * GB, free_bytes: 2 * GB },
      ],
    },
    cache: {
      bytes: 12 * GB,
      entries: 9,
      max_bytes: 20 * GB,
      parts: { jobs: part(10 * GB, 6), functions: part(0, 0), actions: part(2 * GB, 3) },
      mirrors: { bytes: GB, entries: 2, max_bytes: 10 * GB },
      projects: [{ project_id: project.id, bytes: 8 * GB, entries: 5 }],
    },
  });
  try {
    const ci = `on: push\njobs:\n  shown:\n    image: alpine\n    runs-on: [${tag}]\n    steps:\n      - run: make build\n`;
    await call("post", `/projects/${project.id}/repository/commits`, {
      branch: tag,
      start_branch: "main",
      commit_message: "runner page",
      actions: [{ action: "update", file_path: ".forgust/workflows/ci.yml", content: ci }],
    });
    const job = await fake.next();
    fake.phase(job, "step", job.steps.slice(-1)[0].id);

    const section = (name: string) => page.locator("section", { has: page.getByRole("heading", { name, exact: true }) });
    // in the list, a word on each thing to look at
    await page.goto(`${P}/-/settings/ci_cd`);
    const row = page.locator(".item", { hasText: tag });
    await expect(row).toContainText("8 cores, 16 GB");
    // once, whatever the number of disks
    await expect(row.getByText("Disk nearly full")).toHaveCount(1);
    await expect(row).toContainText("More memory promised than it has");
    await row.getByRole("link", { name: new RegExp(tag) }).click();

    await expect(page.getByText("The disk with its jobs is nearly full: 5.0 GB left of 200 GB (2.5%)")).toBeVisible();
    await expect(page.getByText("The disk with its caches is nearly full: 2.0 GB left of 100 GB (2%)")).toBeVisible();
    await expect(page.getByText("Its jobs may use 32 GB together, more than its 16 GB of memory")).toBeVisible();
    await expect(page.locator(".facts-bar")).toContainText("at most 1.5 cores, 32 GB of memory");
    const machine = section("Machine");
    await expect(machine).toContainText("34% of 8 cores");
    await expect(machine).toContainText("4.0 GB of 16 GB (25%)");
    await expect(machine).toContainText("5.0 GB free of 200 GB");
    const caches = section("Caches");
    await expect(caches).toContainText("12 GB of 20 GB (60%)");
    await expect(caches).toContainText("1.0 GB of 10 GB (10%)");
    // the largest first, nothing of what holds nothing
    await expect(caches.locator(".storage-name")).toHaveText(["Jobs' caches", "Actions", P.slice(1)]);
    await expect(caches).toContainText("Other projects: 2.0 GB.");

    // the job is in one of the two lists
    const running = section("Running now");
    await expect(running).toContainText("shown");
    await expect(running).toContainText(/Now make build, \d+s/);
    const ran = section("Jobs");
    await expect(ran).toContainText("No jobs yet.");
    await fake.finish(job, "success");
    await expect(running).toContainText("No job is running on it.", { timeout: 15_000 });
    await expect(ran).toContainText("shown", { timeout: 15_000 });
  } finally {
    fake.close();
    await call("delete", `/runners/${runner.id}`);
  }
});
