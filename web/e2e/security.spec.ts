import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { test, expect, freshProject, isMobile } from "./fixtures";
import { E2E_URL, FakeForgustRunner } from "./forgust-runner";

// Findings from the security reports jobs upload: the Security tab,
// dismissing one, and a merge request's new and fixed findings.

const FIXTURES = join(dirname(fileURLToPath(import.meta.url)), "../../crates/forgust-server/tests/fixtures/security");
const fixture = (name: string) => readFileSync(join(FIXTURES, name));

test("security findings: the tab, dismissing, and a merge request", async ({ page }) => {
  test.skip(isMobile(page), "one run is enough: the API work is the same");
  const tag = `e2e-sec-${Date.now() % 100000}`;
  const ci =
    `on: push\njobs:\n  scan:\n    image: alpine\n    runs-on: [${tag}]\n    steps:\n      - run: scan\n` +
    `    artifacts:\n      reports:\n        sast: gl-sast-report.json\n        dependency-scanning: gl-dependency-scanning-report.json\n`;
  const app = { "app/pyproject.toml": '[project]\nname = "shop-app"\n', "app/db.py": "import sqlite3\n" };
  const { project, web, api, remove } = await freshProject(page, "sec", { ".forgust/workflows/ci.yml": ci, ...app });
  let fake: FakeForgustRunner | null = null;
  try {
    // the Smart View on: each finding ends with the block its file is in
    await api("put", `/projects/${project.id}/smart_view`, { enabled: true });
    await expect.poll(async () => (await api("get", `/projects/${project.id}/repository/map`)).map?.blocks.length, { timeout: 30_000 }).toBeGreaterThan(0);
    const runner = await api("post", `/projects/${project.id}/runners`, { description: tag, tags: [tag], run_untagged: false });
    const forgust = await FakeForgustRunner.start(page.request, E2E_URL, runner.token);
    fake = forgust;
    const runJob = async (reports: [string, Buffer][]) => {
      const job = await forgust.next();
      expect(job.name, "the job").toBe("scan");
      for (const [type, buffer] of reports) await forgust.upload(job, type, buffer);
      await forgust.finish(job, "success");
    };

    // the default branch's scan
    await runJob([
      ["sast", fixture("semgrep-sast.json")],
      ["dependency_scanning", fixture("gemnasium-dependency.json")],
    ]);
    await expect(async () => {
      await page.goto(`${web}/-/security`);
      await expect(page.locator(".finding-row").first()).toBeVisible({ timeout: 1500 });
    }).toPass({ timeout: 20_000 });
    await expect(page.locator(".finding-row")).toHaveCount(3);
    await expect(page.locator(".finding-row").first()).toContainText("Prototype Pollution in lodash");
    await expect(page.locator(".finding-row").first()).toContainText("fixed in 4.17.21");
    await expect(page.locator(".finding-row", { hasText: "app/db.py" }).getByRole("link", { name: "shop-app" })).toHaveAttribute("href", `${web}/-/smart_view?block=shop-app`);
    await expect(page.locator(".finding-block")).toHaveCount(2);

    // dismiss the MD5 one
    await page.locator(".finding-row", { hasText: "broken or risky cryptographic" }).locator(".finding-toggle").click();
    await page.getByLabel("Reason").click();
    await page.getByRole("option", { name: "Used in tests" }).click();
    await page.getByLabel("Comment").fill("a cache key");
    await page.locator(".finding-detail").getByRole("button", { name: "Dismiss" }).click();
    await expect(page.locator(".toast.ok").last()).toContainText("Dismissed");
    await expect(page.locator(".finding-row")).toHaveCount(2);
    await page.getByRole("button", { name: /^Dismissed/ }).click();
    await expect(page.locator(".finding-row")).toHaveCount(1);
    await expect(page.locator(".finding-row")).toContainText("dismissed by");
    // what the list is filtered by is in the address: a reload keeps it
    await expect(page).toHaveURL(/\/-\/security\?state=dismissed$/);
    await page.reload();
    await expect(page.locator(".finding-row")).toContainText("dismissed by");

    // a merge request whose pipeline fixes the SQL injection and adds CodeQL's
    const branch = "fix";
    await api("post", `/projects/${project.id}/repository/commits`, {
      branch,
      start_branch: "main",
      commit_message: "fix",
      actions: [{ action: "create", file_path: "fix.txt", content: "x\n" }],
    });
    const sast = JSON.parse(fixture("semgrep-sast.json").toString());
    sast.vulnerabilities.shift();
    await runJob([["sast", Buffer.concat([Buffer.from(JSON.stringify(sast)), Buffer.from("\n"), fixture("codeql.sarif")])]]);
    const mr = await api("post", `/projects/${project.id}/merge_requests`, { source_branch: branch, title: "Fix" });
    const panel = page.getByRole("region", { name: "Security scanning" });
    await expect(async () => {
      await page.goto(`${web}/-/merge_requests/${mr.iid}`);
      await expect(panel).toContainText("2 new, 1 fixed", { timeout: 1500 });
    }).toPass({ timeout: 20_000 });
    await expect(panel).toContainText("Database query built from user-controlled sources");
    await expect(panel.locator(".finding-title.struck")).toContainText("SQL Injection");
  } finally {
    fake?.close();
    await remove();
  }
});
