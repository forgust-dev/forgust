import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import type { Locator } from "@playwright/test";
import { test, expect, freshProject, isMobile } from "./fixtures";
import { FakeForgustRunner, jobVar } from "./forgust-runner";

// The Smart View: a project's code as blocks, what each needs, and who to ask. A job of
// Forgust's maps the code with the assay image; here a Forgust runner of the test's takes it
// and uploads what assay writes for these files (`assay report`, kept beside this file). The
// instance's Smart View runner tags are changed for the run, then put back.
const REPORT = JSON.parse(readFileSync(join(dirname(fileURLToPath(import.meta.url)), "smart-view-report.json"), "utf8"));

test("the Smart View maps the code into blocks and tells what each needs", async ({ page, browser }) => {
  const tag = `e2e-map-${Date.now() % 100000}`;
  let before: any = null;
  let runnerId: number | null = null;
  let patId: number | null = null;
  let fake: FakeForgustRunner | null = null;
  const { project, web, api, remove } = await freshProject(page, "map", {
    "Cargo.toml": '[workspace]\nmembers = ["api", "core"]\n',
    Dockerfile: "FROM rust\nCOPY . .\nRUN cargo build --release -p api\n",
    "compose.yml": "services:\n  app:\n    build: .\n    depends_on: [db]\n  db:\n    image: postgres:17\n",
    "README.md": "# Map\n",
  });
  // what the CI says of each block: the server's answer, with jobs, coverage, tests and findings
  // put in (the server's reading of real pipelines and reports is the integration tests'), for the
  // map shown: api's from a pipeline of its commit, core's from an earlier one
  await page.route("**/repository/map/ci**", async (route) => {
    const real = await (await route.fetch()).json();
    const finding = (id: number, severity: string, title: string, file: string) => ({ id, severity, title, file });
    await route.fulfill({
      json: {
        ...real,
        // api's: a workflow's matrix, and another workflow's job from an earlier commit, its paths
        // unchanged since; its third job is another forge's, which never runs here
        pipelines: real.commit
          ? [
              {
                iid: 7,
                workflow: "ci",
                commit: real.commit,
                status: "failed",
                created_at: new Date().toISOString(),
                jobs: [
                  { job: "ci/test", id: 71, name: "Tests on stable", status: "success", allow_failure: false, duration: 62 },
                  { job: "ci/test", id: 72, name: "Tests on beta", status: "failed", allow_failure: false, duration: 8 },
                ],
              },
              {
                iid: 5,
                workflow: "api",
                commit: "e".repeat(40),
                status: "failed",
                created_at: new Date(Date.now() - 86_400_000).toISOString(),
                jobs: [{ job: "api/test", id: 51, name: "test", status: "success", allow_failure: false, duration: 12 }],
              },
            ]
          : [],
        coverage: real.commit
          ? {
              blocks: [
                { block: "api", pipeline_iid: 7, commit: real.commit, files: 2, lines: 40, covered: 29 },
                { block: "core", pipeline_iid: 5, commit: "e".repeat(40), files: 1, lines: 8, covered: 2 },
              ],
              elsewhere: { pipeline_iid: 7, files: 1 },
            }
          : null,
        tests: real.commit
          ? {
              blocks: [
                {
                  block: "api",
                  pipeline_iid: 7,
                  commit: real.commit,
                  total: 214,
                  failed: 2,
                  skipped: 3,
                  jobs: 2,
                  failures: [
                    { job: "test", classname: "api::bin/api", name: "orders::create", status: "failed", message: "assertion failed", output: "left: 1\nright: 2", path: "api" },
                  ],
                },
                { block: "core", pipeline_iid: 5, commit: "e".repeat(40), total: 12, failed: 0, skipped: 0, jobs: 1, failures: [] },
              ],
              elsewhere: { pipeline_iid: 7, tests: 4 },
            }
          : null,
        findings: real.findings
          ? {
              blocks: [
                {
                  block: "api",
                  severities: [
                    { severity: "critical", count: 1 },
                    { severity: "high", count: 1 },
                    { severity: "medium", count: 2 },
                  ],
                  first: [finding(41, "critical", "Command injection", "api/src/main.rs"), finding(42, "high", "Weak hash", "api/src/auth.rs"), finding(43, "medium", "Open redirect", "api/src/main.rs")],
                },
              ],
              elsewhere: 2,
            }
          : null,
      },
    });
  });
  try {
    // the crates, in folders: by the commits API
    const crate = (name: string, deps = "") => `[package]\nname = "${name}"\nversion = "0.1.0"\n${deps}`;
    await api("post", `/projects/${project.id}/repository/commits`, {
      branch: "main",
      commit_message: "Add the crates",
      actions: [
        { action: "create", file_path: "api/Cargo.toml", content: crate("api", 'description = "Serves the shop"\n\n[dependencies]\naxum = "0.8"\ncore = { path = "../core" }\n') },
        { action: "create", file_path: "api/src/main.rs", content: "fn main() {}\n" },
        { action: "create", file_path: "core/Cargo.toml", content: crate("core") },
        { action: "create", file_path: "core/src/lib.rs", content: "pub fn f() {}\n" },
      ],
    });

    // off until a Maintainer turns it on
    await page.goto(`${web}/-/smart_view`);
    await expect(page.getByRole("heading", { name: "Smart View" })).toBeVisible();
    await expect(page.getByText("The Smart View is off for this project.")).toBeVisible();
    await expect(page.getByRole("link", { name: "Turn it on in the settings" })).toHaveAttribute("href", `${web}/-/settings/automation#smart-view`);

    // turned on, a job maps the default branch: an instance runner of this test takes it
    before = (await api("get", "/admin/smart_view")).settings;
    await api("put", "/admin/smart_view", { ...before, enabled: true, tags: [tag] });
    const runner = await api("post", "/admin/runners", { description: tag, tags: [tag], run_untagged: false });
    runnerId = runner.id;
    const forgust = await FakeForgustRunner.start(page.request, process.env.FORGUST_E2E_URL ?? "http://127.0.0.1:18491", runner.token);
    fake = forgust;
    await api("put", `/projects/${project.id}/smart_view`, { enabled: true });
    await page.reload();
    await expect(page.getByText("The code is being mapped by")).toBeVisible();
    // the runner takes the map job waiting
    const takeJob = async () => {
      const job = await forgust.next();
      expect(JSON.stringify(job.steps)).toContain("assay report");
      return job;
    };
    // the server is done with it once the map's state moves on
    const settled = async (id: number) => {
      await expect.poll(async () => (await api("get", `/projects/${project.id}/jobs/${id}`)).status).toMatch(/^(success|failed)$/);
    };
    // and uploads what assay writes for its commit: the default branch's map, with what its
    // commits changed to it (`history`)
    const mapJob = async (history: (sha: string) => any) => {
      const job = await takeJob();
      expect(JSON.stringify(job.steps)).toContain("--history");
      const sha = jobVar(job, "CI_COMMIT_SHA")!;
      const report = { ...REPORT, commit: sha, map: { ...REPORT.map, commit: sha }, history: history(sha) };
      await forgust.upload(job, "smart_view", Buffer.from(JSON.stringify(report)));
      await forgust.finish(job, "success");
      await settled(job.id);
      return sha;
    };
    const commits = await api("get", `/projects/${project.id}/repository/commits?ref_name=main`);
    const first = commits[commits.length - 1].id;
    // two commits: the workspace, its image and services, then the crates
    const crates = ["api", "core"];
    const ofCrates = (l: any) => crates.includes(l.from) || crates.includes(l.to);
    const now = Math.floor(Date.now() / 1000);
    const chapter = (commit: string, title: string, at: number, blocks: any[], links: any[]) => ({
      commit,
      author: "E2E",
      email: "e2e@example.com",
      at,
      title,
      changes: { blocks_added: blocks.map((b) => ({ id: b.id, name: b.name, kind: b.kind, ...(b.role ? { role: b.role } : {}) })), links_added: links },
    });
    // the first time, all of them
    const sha = await mapJob((sha) => ({
      chapters: [
        chapter(first, "Start the map", now - 3600, REPORT.map.blocks.filter((b: any) => !crates.includes(b.id)), REPORT.map.links.filter((l: any) => !ofCrates(l))),
        chapter(sha, "Add the crates", now, REPORT.map.blocks.filter((b: any) => crates.includes(b.id)), REPORT.map.links.filter(ofCrates)),
      ],
    }));

    // the page takes the map in when the job is done
    // compose.yml declares the services but holds no block's files
    await expect(page.getByText("5 blocks · 4 links · 3 files in no block")).toBeVisible();
    const card = (id: string) => page.locator(`.smart-card[data-id="${id}"]`);
    for (const id of ["app", "db", "image", "api", "core"]) await expect(card(id)).toBeVisible();
    await expect(card("api")).toContainText("Rust crate · API");
    await expect(card("api")).toContainText("Serves the shop");
    await expect(card("db")).toContainText("postgres:17");
    // what each is at a glance: its technology's logo, named on hover
    await expect(card("api").locator(".smart-mark title")).toHaveText("Rust");
    await expect(card("db").locator(".smart-mark title")).toHaveText("PostgreSQL");
    if (!isMobile(page)) await expect(page.getByRole("link", { name: "Smart View" }).first()).toBeVisible();

    // the first visit tells the map's story, and plays it: the next commit comes by itself
    const visit = page.locator(".smart-visit");
    await expect(visit).toContainText("The story of this map. From 3 blocks in");
    await expect(visit).toContainText("to 5 blocks now: 2 changes by 1 person.");
    await visit.getByRole("button", { name: "Watch it grow" }).click();
    await expect(page).toHaveURL(new RegExp(`[?&]history=${first}`));
    await expect(page.locator(".smart-history-chapter")).toContainText("Start the map");
    await expect(page).toHaveURL(new RegExp(`[?&]history=${sha}`), { timeout: 5000 });
    await expect(page.getByRole("button", { name: "Play the history" })).toBeVisible();
    await page.getByRole("button", { name: "Back to the map of now" }).click();
    await expect(page).not.toHaveURL(/history=/);

    // a commit pushed while the page is open: it says the commit is being mapped, then takes its
    // map in, all without a reload
    await page.evaluate(() => ((window as any).notReloaded = true));
    await api("post", `/projects/${project.id}/repository/commits`, {
      branch: "main",
      commit_message: "A line in the README",
      actions: [{ action: "update", file_path: "README.md", content: "# Map\n\nMapped again.\n" }],
    });
    await expect(page.getByText(/A newer commit \(\w{8}\) is being mapped by pipeline #\d+/)).toBeVisible();
    // read since the last head: the README's commit changes nothing on the map
    await mapJob(() => ({ since: sha, chapters: [] }));
    await expect(page.getByText(/is being mapped by/)).toBeHidden();
    await expect(page.getByText("5 blocks · 4 links · 3 files in no block")).toBeVisible();
    expect(await page.evaluate(() => (window as any).notReloaded)).toBe(true);

    // a commit whose job failed: why, in a sentence of its own, over the map of the one before
    await api("post", `/projects/${project.id}/repository/commits`, {
      branch: "main",
      commit_message: "Another line in the README",
      actions: [{ action: "update", file_path: "README.md", content: "# Map\n\nMapped again, then not.\n" }],
    });
    const failed = await takeJob();
    await forgust.finish(failed, "failed");
    await settled(failed.id);
    const unmapped = page.getByRole("alert").filter({ hasText: "could not be mapped" });
    await expect(unmapped).toContainText(`The commit ${jobVar(failed, "CI_COMMIT_SHA")!.slice(0, 8)} could not be mapped (pipeline #`);
    await expect(unmapped).toContainText("): the job ended (failed) without a report. This is the map of an earlier one.");
    await expect(page.getByText("5 blocks · 4 links · 3 files in no block")).toBeVisible();

    // a block chosen: what it needs and what needs it, each with the link and the file that says so
    await card("api").click();
    await expect(page).toHaveURL(/[?&]block=api\b/);
    const panel = page.getByRole("complementary", { name: "api, details" });
    await expect(panel.getByRole("heading", { name: "api", exact: true })).toBeVisible();
    const row = (details: Locator, name: string) => details.locator("li").filter({ has: page.getByRole("button", { name, exact: true }) });
    await expect(row(panel, "core")).toContainText("uses");
    await expect(row(panel, "core").getByRole("link", { name: "From api/Cargo.toml" })).toHaveAttribute("href", `${web}/-/blob/main/api/Cargo.toml`);
    await expect(row(panel, "image")).toContainText("builds");
    await expect(row(panel, "image").getByRole("link", { name: "From Dockerfile" })).toBeVisible();
    // where it is, and the manifest it was found in
    await expect(panel.getByRole("link", { name: "Cargo.toml", exact: true })).toHaveAttribute("href", `${web}/-/blob/main/api/Cargo.toml`);
    // what its tests cover, from a pipeline's coverage report: its CI part, though no job names it
    const checks = panel.locator("section").filter({ has: page.getByRole("heading", { name: /^CI/ }) });
    await expect(checks).toContainText("72.5 % of its lines covered");
    await expect(checks).toContainText("In 2 files · pipeline #7");
    await expect(checks.getByRole("link", { name: "pipeline #7" }).first()).toHaveAttribute("href", `${web}/-/pipelines/7`);
    // how its tests went, the first failure opening on its message and output, the others counted
    await expect(checks).toContainText("2 of 214 tests failing");
    await expect(checks).toContainText("In 2 jobs · pipeline #7 · 3 skipped");
    const failure = checks.getByRole("button", { name: "api::bin/api › orders::create in test" });
    await failure.click();
    await expect(failure).toHaveAttribute("aria-expanded", "true");
    await expect(checks.locator(".test-output")).toHaveText("assertion failed\n\nleft: 1\nright: 2");
    await expect(checks).toContainText("1 more failing in pipeline #7");
    // its jobs, under the pipeline that last ran each: the matrix's two, the other workflow's from an
    // earlier commit, then the one that has not run here
    await expect(checks.locator(".smart-count")).toHaveText("4");
    await expect(checks.getByRole("link", { name: "Tests on beta" })).toHaveAttribute("href", `${web}/-/jobs/72`);
    await expect(checks.locator(".smart-from")).toContainText([/^From pipeline #7 \(ci\) · failed · /, /^From pipeline #5 \(api\), of an earlier commit · failed on other jobs · /]);
    await expect(checks.locator("li").filter({ hasText: "site/deploy" })).toContainText("not run on this branch");
    // a job that failed lights its block, and what depends on it waits
    await expect(panel.getByRole("button", { name: "CI failed" })).toBeVisible();
    await expect(card("image").getByLabel("Waits on api")).toBeAttached();
    // the open findings in its files, the most severe first, each opening on the Security page
    const findings = panel.locator("section").filter({ has: page.getByRole("heading", { name: /^Findings/ }) });
    await expect(findings.locator(".smart-count")).toHaveText("4");
    await expect(findings.locator(".sev")).toHaveText(["Critical", "High", "Medium"]);
    await expect(findings.getByRole("link", { name: "Command injection" })).toHaveAttribute("href", `${web}/-/security?finding=41`);
    await expect(findings.locator("li").first()).toContainText("src/main.rs");
    await expect(findings).toContainText("1 more · 1 critical, 1 high, 2 medium, open on the default branch");
    // and what the reports name out of every block
    await expect(page.locator(".smart-notes")).toContainText("The coverage report of pipeline #7 also names 1 file in no block.");
    await expect(page.locator(".smart-notes")).toContainText("2 open findings are in no block: in a file out of them, or in an image.");
    await expect(page.locator(".smart-notes")).toContainText(
      "4 tests of pipeline #7 are in no block: in a file out of them, or their report does not say which file holds them.",
    );
    // since when each link is there, and what the history tells of the block
    await expect(row(panel, "core")).toContainText(`since ${sha.slice(0, 7)}`);
    const told = panel.locator("section").filter({ has: page.getByRole("heading", { name: /^History/ }) });
    await expect(told).toContainText("Added · Now uses core");
    await expect(told.getByRole("link", { name: "Add the crates" })).toHaveAttribute("href", `${web}/-/commit/${sha}`);
    // and opens the map as it was then
    await told.getByRole("button", { name: /^The map then:/ }).click();
    await expect(page).toHaveURL(new RegExp(`[?&]history=${sha}`));
    await page.getByRole("button", { name: "Back to the map of now" }).click();
    await expect(page.getByRole("complementary", { name: "api, details" })).toBeVisible();

    // from one block to the next: the image, and who made it
    await panel.getByRole("button", { name: "image", exact: true }).click();
    const image = page.getByRole("complementary", { name: "image, details" });
    await expect(row(image, "app")).toContainText("runs");
    await expect(row(image, "app").getByRole("link", { name: "From compose.yml" })).toBeVisible();
    await expect(image.getByText("E2E", { exact: true })).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(page.locator(".smart-panel")).toHaveCount(0);
    await expect(page).not.toHaveURL(/block=/);

    // a block found by its name: Enter chooses it
    const find = page.getByRole("searchbox", { name: "Find a block" });
    await find.fill("core");
    await expect(page.locator(".smart-find-count")).toHaveText("1 block");
    await find.press("Enter");
    await expect(page).toHaveURL(/[?&]block=core\b/);
    // its coverage from the newest pipeline whose reports name its files, one of an earlier commit
    const coreCi = page.getByRole("complementary", { name: "core, details" }).locator("section").filter({ has: page.getByRole("heading", { name: /^CI/ }) });
    await expect(coreCi).toContainText("25 % of its lines covered");
    await expect(coreCi).toContainText("In 1 file · pipeline #5, of an earlier commit");
    await expect(coreCi).toContainText("12 tests passing");
    await expect(coreCi).toContainText("In 1 job · pipeline #5, of an earlier commit");

    // the blocks only one person knows, to share: one person made api's six commits; core's
    // twelve come from six people (the report shows five), none with a fifth of them
    await page.goto(`${web}/-/smart_view`);
    await expect(card("api").locator(".smart-solo")).toHaveText("1 person");
    await expect(card("core").locator(".smart-solo")).toHaveCount(0);
    await page.getByRole("button", { name: "1 block known by one person" }).click();
    await expect(page).toHaveURL(/[?&]share=1\b/);
    const share = page.getByRole("region", { name: "To share" });
    await expect(share.getByRole("button", { name: "api", exact: true })).toBeVisible();
    await expect(share.getByRole("button", { name: "core", exact: true })).toHaveCount(0);

    // the map through its history, a commit at a time, then back to now
    await page.goto(`${web}/-/smart_view`);
    await page.getByRole("button", { name: /^2 changes since / }).click();
    await expect(page).toHaveURL(new RegExp(`[?&]history=${sha}`));
    const chapterNow = page.locator(".smart-history-chapter");
    await expect(chapterNow).toContainText("Add the crates");
    await expect(chapterNow).toContainText("Adds 2 blocks: api and core");
    await page.getByRole("button", { name: "The change before" }).click();
    await expect(page).toHaveURL(new RegExp(`[?&]history=${first}`));
    await expect(chapterNow).toContainText("The first map: 3 blocks and 2 links.");
    await page.getByRole("button", { name: "Back to the map of now" }).click();
    await expect(page).not.toHaveURL(/history=/);

    // a visit after a commit not seen yet: said, and what it brought marked on the map
    await page.evaluate(([key, commit]) => localStorage.setItem(key, commit), [`forgust.smart-view.seen.${project.id}`, first]);
    await page.reload();
    await expect(page.locator(".smart-visit")).toContainText("1 change since your last visit: Adds 2 blocks: api and core");
    await expect(card("api")).toHaveClass(/\bmark-added\b/);
    await expect(card("app")).not.toHaveClass(/\bmark-added\b/);
    await page.locator(".smart-visit").getByRole("button", { name: "Show them" }).click();
    await expect(page).toHaveURL(new RegExp(`[?&]history=${sha}`));

    // what a change reaches, through others too; lit up when asked
    await page.goto(`${web}/-/smart_view?block=api`);
    const api2 = page.getByRole("complementary", { name: "api, details" });
    await expect(api2.getByText("It reaches 2 blocks: those that use it, and these:")).toBeVisible();
    await expect(row(api2, "app")).toContainText("through image");
    await api2.getByRole("button", { name: "Light them up" }).click();
    await expect(page).toHaveURL(/[?&]impact=1\b/);
    await expect(card("app")).not.toHaveClass(/\bdim\b/);
    await expect(card("core")).toHaveClass(/\bdim\b/);

    // a correction, written into a new assay.toml in the editor
    await api2.getByRole("button", { name: "Rename or describe" }).click();
    await api2.getByLabel("Name", { exact: true }).fill("API");
    await api2.getByRole("button", { name: "Write it in assay.toml" }).click();
    await expect(page).toHaveURL(new RegExp(`${web}/-/new/main`));
    await expect(page.getByLabel("File path")).toHaveValue("assay.toml");
    // the editor is CodeMirror: a line of the file is a line of it
    await expect(page.getByRole("textbox", { name: "File content" }).locator(".cm-line")).toContainText(["[blocks.api]", 'name = "API"']);

    // a file's page names its block and who to ask
    await page.goto(`${web}/-/blob/main/api/Cargo.toml`);
    await expect(page.locator(".block-chip")).toContainText("api");

    // a merge request draws what it changes and what it may break, lit up in the Smart View
    if (!isMobile(page)) {
      await api("post", `/projects/${project.id}/repository/commits`, {
        branch: "more-core",
        start_branch: "main",
        commit_message: "More core",
        actions: [
          { action: "create", file_path: "core/src/more.rs", content: "pub fn g() {}\n" },
          { action: "update", file_path: "core/Cargo.toml", content: crate("core", '\n[dependencies]\nsqlx = "0.8"\n') },
          { action: "create", file_path: "api/openapi.json", content: "{}\n" },
        ],
      });
      const mr = await api("post", `/projects/${project.id}/merge_requests`, { source_branch: "more-core", title: "More core" });
      // its head's job carries its base, which assay compares the contracts with: the runner
      // uploads what assay writes, an operation removed and some added to the API's description,
      // read by the app; a message gone from a .proto and a field numbered again; a GraphQL query
      // and two types
      const job = await takeJob();
      expect(JSON.stringify(job.steps)).not.toContain("--history");
      const base = jobVar(job, "ASSAY_BASE");
      expect(base, "its base").toBe((await api("get", `/projects/${project.id}/repository/commits?ref_name=main`))[0].id);
      const head = jobVar(job, "CI_COMMIT_SHA")!;
      const field = (name: string) => ({ kind: "field", schema: "Pet", name });
      const contracts = [
        {
          path: "api/openapi.json",
          kind: "openapi",
          how: "changed",
          readers: ["app"],
          removed: [{ kind: "operation", name: "DELETE /pets/{id}" }],
          added: [{ kind: "operation", name: "GET /owners" }, { kind: "schema", name: "Owner" }, field("born"), field("owner")],
        },
        {
          path: "proto/shop.proto",
          kind: "proto",
          how: "changed",
          readers: ["core"],
          removed: [
            { kind: "schema", name: "Refund" },
            { kind: "field", schema: "Payment", name: "amount = 2" },
          ],
          added: [{ kind: "field", schema: "Payment", name: "amount = 3" }],
        },
        {
          path: "schema.graphql",
          kind: "graphql",
          how: "changed",
          readers: [],
          removed: [],
          added: [{ kind: "operation", name: "query order" }, { kind: "schema", name: "Money" }, { kind: "schema", name: "Total" }],
        },
      ];
      // and six more files: the drawing shows three of them, then counts the others
      for (let i = 1; i <= 6; i++) contracts.push({ path: `proto/more${i}.proto`, kind: "proto", how: "added", readers: [], removed: [], added: [] });
      // what its migrations do to the database, net: a column dropped, a table created and one more
      // column; a statement assay does not read; and a migration already there it changes
      const migrations = [
        {
          path: "db/migrations",
          how: "changed",
          readers: ["db"],
          done: [
            { what: "create_table", name: "owners" },
            { what: "drop_column", name: "pets", column: "tag" },
            { what: "add_column", name: "pets", column: "owner_id" },
          ],
          unread: 1,
          added: ["db/migrations/0003_owners.sql"],
          edited: ["db/migrations/0001_init.sql"],
        },
      ];
      // its Cargo.toml now names the database: a link that comes with it
      const connects = { from: "core", to: "db", kind: "connects", certainty: "declared", via: "core/Cargo.toml" };
      // Pat, a developer here, wrote the app: who to ask for it
      const pat = `pat-${Date.now() % 100000}`;
      const password = `${pat}-Pass-2026!`;
      patId = (await api("post", "/admin/users", { username: pat, email: `${pat}@example.com`, password })).id;
      await api("post", `/projects/${project.id}/members`, { username: pat, access_level: "developer" });
      const wrote = { name: "Pat", email: `${pat}@example.com`, commits: 3, last: "2026-11-23" };
      // and core's CODEOWNERS line names nobody who could have an account
      const mapped = REPORT.map.blocks.map((b: any) => (b.id === "app" ? { ...b, people: [wrote] } : b.id === "core" ? { ...b, owners: ["@\\nobody"] } : b));
      const report = {
        ...REPORT,
        commit: head,
        map: { ...REPORT.map, commit: head, blocks: mapped, links: [...REPORT.map.links, connects] },
        base: { commit: base, contracts, migrations },
      };
      await forgust.upload(job, "smart_view", Buffer.from(JSON.stringify(report)));
      await forgust.finish(job, "success");
      await settled(job.id);
      await page.goto(`${web}/-/merge_requests/${mr.iid}`);
      const fact = (label: RegExp) => page.locator(".fact").filter({ has: page.locator(".fact-label", { hasText: label }) });
      // the blocks it changes, the most changed first
      await expect(fact(/^Blocks changed$/).locator(".block-chip-name")).toHaveText(["core", "api"]);
      // a name, where a link to it would stop the page
      await expect(fact(/^Blocks changed$/).getByRole("group", { name: "Known by \\nobody, Ada" })).toBeVisible();

      // what no check sees, in the drawing's title and in the merge box, which lets it merge
      const drawn = page.getByRole("region", { name: "Smart View" });
      const box = page.getByRole("region", { name: "Merge readiness" });
      await expect(drawn.locator(".map-fact")).toHaveText(["May break app", "Deletes data"]);
      await expect(box.getByRole("heading")).toHaveText("2 things to check");
      await expect(box).toContainText("Nothing blocks the merge");
      await expect(box.locator(".checks li.warn")).toHaveText(["May break app", "Deletes data"]);

      // a row for each thing it reaches. A file that loses something, and the block that uses it
      const rows = drawn.locator(".map-row");
      await expect(rows).toHaveCount(3);
      const app = drawn.locator('[data-target="reads app"]');
      await expect(rows.nth(0).locator(".map-verb")).toHaveText("may break");
      await expect(app).toContainText("Still uses this file");
      const removed = "\u2212Removed: ";
      const added = "+Added: ";
      await expect(rows.nth(0).locator(".map-diff li")).toHaveText([`${removed}DELETE /pets/{id}`, `${added}GET /owners`, `${added}2 fields`, `${added}schema Owner`]);
      await rows.nth(0).getByRole("button", { name: "2 fields" }).click();
      await expect(rows.nth(0).locator(".map-diff li")).toContainText(["DELETE /pets/{id}", "GET /owners", "2 fields", "Pet.born", "Pet.owner", "schema Owner"]);
      // the data a migration deletes, what it does net; a migration already there that it changes
      await expect(rows.nth(1).locator(".map-verb")).toHaveText("deletes");
      await expect(rows.nth(1)).toContainText("Data in pets");
      await expect(rows.nth(1)).toContainText("A revert does not bring it back");
      await expect(rows.nth(1).locator(".map-diff li")).toHaveText([`${removed}drop pets.tag`, `${added}create table owners`, `${added}add pets.owner_id`, "?1 statement not read"]);
      await expect(rows.nth(1).locator(".map-note.care")).toHaveText("Changes 0001_init.sql, already there: a database that ran it does not run it again");
      // a link that comes
      await expect(rows.nth(2).locator(".map-verb")).toHaveText("now connects to");
      await expect(rows.nth(2).locator('[data-target="ok db"]')).toContainText("Service \u00b7 database");
      await expect(rows.nth(2).locator(".map-diff li")).toHaveText([`${added}db`]);

      // what reaches nobody else is one line: three files, the others on asking, each a click away
      const rest = drawn.locator(".map-also");
      await expect(rest).toHaveCount(3);
      await drawn.getByRole("button", { name: "5 more" }).click();
      await expect(rest).toHaveCount(8);
      await drawn.getByRole("button", { name: "What changes in proto/shop.proto" }).click();
      const proto = drawn.locator(".map-rest .map-tile");
      await expect(proto.locator(".map-diff li")).toHaveText([`${removed}Payment.amount = 2`, `${removed}type Refund`, `${added}Payment.amount = 3`]);
      // core reads it and changes too: it goes along, and is not said to break
      await expect(proto.locator(".map-note")).toContainText("core, also changed here");

      // on a phone it comes right under the merge box, which has said what may break already
      await page.setViewportSize({ width: 390, height: 844 });
      await expect(page.locator(".mr-aside .map-card")).toBeVisible();
      await expect(page.locator(".mr-main .map-card")).toHaveCount(0);
      await expect(drawn.locator(".map-fact")).toHaveCount(0);
      expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(390);
      await page.setViewportSize({ width: 1440, height: 900 });
      await expect(page.locator(".mr-main .map-card")).toBeVisible();

      // the same over the Smart View: in a sentence, then on the blocks, the others stepping back.
      // Its migrations are in no block: their data is the block's that runs them
      await drawn.getByRole("link", { name: "Smart View", exact: true }).click();
      const says = page.getByRole("region", { name: `What !${mr.iid} does` });
      const said = (verb: string) => says.locator(".smart-says-set").filter({ hasText: verb }).locator(".block-chip-name");
      await expect(said("Changes")).toHaveText(["core", "api"]);
      await expect(said("May break")).toHaveText(["app"]);
      await expect(said("Deletes data in")).toHaveText(["db"]);
      const marked = { core: "Changed", api: "Changed", app: "May break", db: "Data deleted" };
      for (const [id, mark] of Object.entries(marked)) await expect(card(id).locator(".smart-mark-tag")).toHaveText(mark);
      await expect(card("image")).toHaveClass(/\bdim\b/);
      // the link that comes, and one the map has not: the app reads a file of the API. Each line
      // has its arrowhead
      await expect(page.locator(".smart-link-label")).toHaveText(["now uses", "still uses"]);
      const heads = await page.locator("path.smart-link").evaluateAll((all) => all.map((p) => !!document.getElementById(/#([^'")]+)/.exec(p.getAttribute("marker-end") ?? "")?.[1] ?? "")));
      expect(heads).toEqual(Array(6).fill(true));
      // a block chosen from the sentence: what it does to it comes first, and who to ask
      await said("May break").click();
      const does = (id: string) => page.getByRole("complementary", { name: `${id}, details` }).locator(".smart-does");
      await expect(does("app").getByRole("heading")).toHaveText(`!${mr.iid} may break it`);
      await expect(does("app")).toContainText("It uses openapi.json of");
      await expect(does("app").locator(".map-diff li")).toHaveText([`${removed}DELETE /pets/{id}`]);
      await expect(does("app").getByRole("button", { name: `Ask @${pat} to review` })).toBeVisible();
      // the app and the API it uses stay beside the details, not under them
      const panel = (await page.locator(".smart-panel").boundingBox())!;
      for (const id of ["app", "api"]) {
        const right = async () => {
          const at = (await card(id).boundingBox())!;
          return at.x + at.width;
        };
        await expect.poll(right).toBeLessThan(panel.x);
      }
      await said("Deletes data in").click();
      await expect(does("db").getByRole("heading")).toHaveText(`Changed by !${mr.iid}`);
      await expect(does("db")).toContainText("Deletes data: a revert does not bring it back");
      await expect(does("db")).toContainText("Now used by");
      // on a phone, only the blocks it does something to
      await page.keyboard.press("Escape");
      await page.setViewportSize({ width: 390, height: 844 });
      await expect(page.locator(".smart-card .smart-name")).toHaveText(["app", "db", "api", "core"]);
      expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(390);
      await page.setViewportSize({ width: 1440, height: 900 });
      // and back to the whole map
      await says.getByRole("button", { name: "Show the whole map" }).click();
      await expect(page).not.toHaveURL(/mr=/);
      await expect(page.getByText("5 blocks · 4 links · 3 files in no block")).toBeVisible();
      await expect(says).toHaveCount(0);
      await page.goBack();

      // asked from the drawing, Pat is a reviewer: it waits for them
      await app.getByRole("button", { name: `Ask @${pat} to review` }).click();
      await expect(page.getByText("Asked to review")).toBeVisible();
      await expect(fact(/^Reviewers$/)).toContainText(pat);
      await expect(app).toContainText(`Waiting for @${pat}`);
      await expect(app.getByRole("button")).toHaveCount(0);

      // a push while a comment is written: both stay while a job maps it, all without a reload
      const comment = page.getByRole("textbox", { name: "Comment" });
      await comment.fill("What of the old app?");
      const push = (n: number) =>
        api("post", `/projects/${project.id}/repository/commits`, {
          branch: "more-core",
          commit_message: `Count to ${n}`,
          actions: [{ action: "update", file_path: "core/src/more.rs", content: `pub fn g() -> u8 {\n    ${n}\n}\n` }],
        });
      await push(1);
      await expect(page.locator(".mr-route")).toContainText("2 commits");
      await expect(drawn.locator(".map-fact")).toHaveText(["May break app", "Deletes data"]);
      // the job fails: what the version before did is not this one's
      await forgust.finish(await takeJob(), "failed");
      await expect(drawn.locator(".map-fact")).toContainText(["now connects to"]);
      await expect(box.getByRole("heading")).toHaveText("Ready to merge");
      // another push, mapped: what it says is of this version (here, without the migrations)
      await push(2);
      const again = await takeJob();
      const tip = jobVar(again, "CI_COMMIT_SHA")!;
      await forgust.upload(again, "smart_view", Buffer.from(JSON.stringify({ ...report, commit: tip, map: { ...report.map, commit: tip }, base: { commit: base, contracts } })));
      await forgust.finish(again, "success");
      await expect(drawn.locator(".map-fact")).toHaveText(["May break app"]);
      await expect(box.getByRole("heading")).toHaveText("May break app");
      await expect(box).toContainText("Does not block the merge");
      await expect(comment).toHaveValue("What of the old app?");

      // Pat knows the app: once they approved, nothing says that it may break
      const theirs = await browser.newContext({ storageState: { cookies: [], origins: [] } });
      expect((await theirs.request.post("/api/v1/auth/login", { data: { login: pat, password } })).ok()).toBeTruthy();
      const { csrf_token } = await (await theirs.request.get("/api/v1/session")).json();
      const approval = await theirs.request.post(`/api/v1/projects/${project.id}/merge_requests/${mr.iid}/approve`, { headers: { "x-csrf-token": csrf_token } });
      expect(approval.ok(), await approval.text()).toBeTruthy();
      await theirs.close();
      await expect(app).toContainText(`Approved by @${pat}`);
      await expect(drawn.locator(".map-fact")).toHaveText(["Changes 9 APIs"]);
      await expect(box.getByRole("heading")).toHaveText("Ready to merge");

      // nor on the map, where the app steps back
      await drawn.getByRole("link", { name: "Smart View", exact: true }).click();
      await expect(said("Changes")).toHaveText(["core", "api"]);
      await expect(said("May break")).toHaveCount(0);
      await expect(card("core")).not.toHaveClass(/\bdim\b/);
      await expect(card("app")).toHaveClass(/\bdim\b/);
      await page.goto(`${web}/-/smart_view?mr=${mr.iid}&block=app`);
      await expect(does("app")).toContainText(`Approved by @${pat}`);
    }
  } finally {
    fake?.close();
    if (before) await api("put", "/admin/smart_view", before);
    if (runnerId) await api("delete", `/runners/${runnerId}`);
    await remove();
    if (patId) await api("delete", `/admin/users/${patId}`);
  }
});
