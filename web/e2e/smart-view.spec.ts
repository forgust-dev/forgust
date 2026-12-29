import { request as http, type APIRequestContext, type Locator } from "@playwright/test";
import { test, expect, ADMIN, at, freshProject, isMobile } from "./fixtures";
import { E2E_URL, FakeForgustRunner } from "./forgust-runner";

// The Smart View: a project's code as blocks, what each needs, and who to ask. The server maps
// each new commit of the default branch and of an open merge request by itself (assay): the maps
// here are those of the files the spec pushes.

// api's CI jobs, which their paths do not tell
const assayToml = '[blocks.api]\njobs = ["ci/test", "api/test", "site/deploy"]\n';

test("the Smart View maps the code into blocks and tells what each needs", async ({ page }) => {
  // each commit's map is made by the server, one after the other
  test.setTimeout(120_000);
  let patId: number | null = null;
  let asPat: APIRequestContext | null = null;
  const { project, web, api, remove } = await freshProject(page, "map", {
    "Cargo.toml": '[workspace]\nmembers = ["api", "core"]\n',
    Dockerfile: "FROM rust\nCOPY . .\nRUN cargo build --release -p api\n",
    "compose.yml": "services:\n  app:\n    build: .\n    depends_on: [db]\n  db:\n    image: postgres:17\n",
    "README.md": "# Map\n",
    "assay.toml": assayToml,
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
  // and that it breaks api: which blocks are broken is the server's to say (its tests', and the
  // next one's here)
  const broken = "**/repository/map/broken";
  await page.route(broken, async (route) => {
    const { map } = await api("get", `/projects/${project.id}/repository/map`);
    const block = map?.blocks.find((b: { id: string }) => b.id === "api");
    const one = { block, job_id: 72, job: "Tests on beta", pipeline_iid: 7, at: new Date().toISOString(), tests: 2, first: ["orders::create"], ask: null };
    await route.fulfill({ json: { blocks: block ? [one] : [], more: 0 } });
  });
  try {
    // Pat, a Maintainer here, commits as themself
    const pat = `pat-${Date.now() % 100000}`;
    const password = `${pat}-Pass-2026!`;
    patId = (await api("post", "/admin/users", { username: pat, email: `${pat}@example.com`, password })).id;
    await api("post", `/projects/${project.id}/members`, { username: pat, access_level: "maintainer" });
    const pats = await http.newContext({ baseURL: E2E_URL });
    asPat = pats;
    const login = await pats.post("/api/v1/auth/login", { data: { login: pat, password } });
    expect(login.ok(), await login.text()).toBeTruthy();
    const patCsrf = { "x-csrf-token": (await login.json()).session.csrf_token as string };
    // a commit by the commits API, its id; Pat's when `by` is
    const commit = async (body: object, by: "pat" | null = null) => {
      const url = `/projects/${project.id}/repository/commits`;
      if (!by) return (await api("post", url, body)).id as string;
      const r = await pats.post(`/api/v1${url}`, { headers: patCsrf, data: body });
      expect(r.ok(), await r.text()).toBeTruthy();
      return (await r.json()).id as string;
    };
    // the map the server made last, of the default branch or of a merge request's head
    const mapped = (sha: string, mr?: number) =>
      expect
        .poll(async () => (await api("get", `/projects/${project.id}/repository/map${mr ? `?merge_request=${mr}` : ""}`)).map?.commit, { timeout: 30_000 })
        .toBe(sha);

    // the crates, in folders: by the commits API
    const crate = (name: string, deps = "") => `[package]\nname = "${name}"\nversion = "0.1.0"\n${deps}`;
    const crates = await commit({
      branch: "main",
      commit_message: "Add the crates",
      actions: [
        { action: "create", file_path: "api/Cargo.toml", content: crate("api", 'description = "Serves the shop"\n\n[dependencies]\naxum = "0.8"\ncore = { path = "../core" }\n') },
        { action: "create", file_path: "api/src/main.rs", content: "fn main() {}\n" },
        { action: "create", file_path: "core/Cargo.toml", content: crate("core") },
        { action: "create", file_path: "core/src/lib.rs", content: "pub fn f() {}\n" },
      ],
    });
    // api, changed again and again by one person
    let sha = crates;
    for (let i = 1; i <= 4; i++) {
      sha = await commit({
        branch: "main",
        commit_message: `Serve ${i} more`,
        actions: [{ action: "update", file_path: "api/src/main.rs", content: `fn main() {}\n${"// more\n".repeat(i)}` }],
      });
    }
    const first = (await api("get", `/projects/${project.id}/repository/commits?ref_name=main`)).at(-1).id as string;

    // off until a Maintainer turns it on, from its page: it says what it would show
    await page.goto(`${web}/-/smart_view`);
    await expect(page.getByRole("heading", { name: "Smart View" })).toBeVisible();
    await expect(page.getByRole("heading", { name: `See what ${project.name} is made of` })).toBeVisible();

    // turned on, the server maps the default branch, and the page takes the map in when it is done
    await page.getByRole("button", { name: "Turn on the Smart View" }).click();
    await expect(page.getByText("Smart View turned on")).toBeVisible();
    await mapped(sha);
    // it opens on the main parts: api, which stands for its image and the service that runs it too,
    // then core, which api needs; what the code runs with under them
    const part = (id: string) => page.locator(`.part-card[data-part="${id}"]`);
    await expect(page.getByRole("radio", { name: "Main parts" })).toBeChecked();
    await expect(part("api")).toContainText("Serves the shop");
    await expect(part("core")).toBeVisible();
    await expect(page.locator(".parts-runs")).toContainText("PostgreSQLDatabase");
    if (!isMobile(page)) {
      await expect(page.locator(".parts-lines g")).toHaveCount(1);
      // the part chosen on the right shows beside its details, not under them; back once they close
      const size = page.viewportSize()!;
      await page.setViewportSize({ width: 960, height: 800 });
      const edges = async () => ((r) => ({ left: r!.x, right: r!.x + r!.width }))(await part("core").boundingBox());
      const { right } = await edges();
      await part("core").click();
      const side = (await page.locator(".smart-panel").boundingBox())!;
      expect(right).toBeGreaterThan(side.x);
      await expect.poll(async () => (await edges()).right).toBeLessThan(side.x);
      expect((await edges()).left).toBeGreaterThan((await page.locator(".parts-frame").boundingBox())!.x);
      await page.keyboard.press("Escape");
      await expect.poll(async () => (await edges()).right).toBeCloseTo(right, 0);
      await page.setViewportSize(size);
    }
    // every block, on the other tab
    await page.getByRole("radio", { name: /^All/ }).click();
    await expect(page).toHaveURL(/[?&]view=all\b/);
    // compose.yml declares the services but holds no block's files, nor does assay.toml
    await expect(page.locator(".smart-facts > span")).toHaveText(["5 blocks", "4 links", "4 files in no block"]);
    const card = (id: string) => page.locator(`.smart-card[data-id="${id}"]`);
    for (const id of ["app", "db", "image", "api", "core"]) await expect(card(id)).toBeVisible();
    await expect(card("api")).toContainText("Rust crate · API");
    await expect(card("api")).toContainText("Serves the shop");
    await expect(card("db")).toContainText("postgres:17");
    // what each is at a glance: its technology's logo, named on hover
    await expect(card("api").locator(".smart-mark title")).toHaveText("Rust");
    await expect(card("db").locator(".smart-mark title")).toHaveText("PostgreSQL");
    if (!isMobile(page)) await expect(page.getByRole("link", { name: "Smart View" }).first()).toBeVisible();

    // the map's history is for who asks, a button of the bar pressed while it shows, and plays: the
    // next commit comes by itself
    const tools = page.locator(".smart-tools");
    await tools.getByRole("button", { name: /^History: 2 changes/ }).click();
    await expect(page).toHaveURL(new RegExp(`[?&]history=${crates}`));
    await expect(tools.getByRole("button", { name: /^History/ })).toHaveAttribute("aria-pressed", "true");
    await expect(page.locator(".smart-history-story")).toContainText("From 3 blocks in");
    await expect(page.locator(".smart-history-story")).toContainText("to 5 blocks now: 2 changes by 2 people.");
    await page.getByRole("button", { name: "Play the history" }).click();
    await expect(page).toHaveURL(new RegExp(`[?&]history=${first}`));
    await expect(page.locator(".smart-history-chapter")).toContainText("init");
    await expect(page).toHaveURL(new RegExp(`[?&]history=${crates}`), { timeout: 5000 });
    await expect(page.getByRole("button", { name: "Play the history" })).toBeVisible();
    // left while it plays, the next page's code taking its time: no step brings it back
    await page.getByRole("button", { name: "Play the history" }).click();
    await expect(page).toHaveURL(new RegExp(`[?&]history=${first}`));
    const code = /\/assets\/.*\.js$/;
    await page.route(code, () => {});
    const [menu, name, to] = isMobile(page) ? [".bottom-bar", "MR", "merge_requests"] : [".sidebar", "Analytics", "analytics"];
    await page.locator(menu).getByRole("link", { name }).click();
    await page.waitForTimeout(1800);
    await at(page, `${web}/-/${to}`);
    await page.goBack();
    await expect(page).toHaveURL(new RegExp(`[?&]history=${first}`));
    await expect(page.getByRole("button", { name: "Play the history" })).toBeVisible();
    await page.unroute(code);
    await page.getByRole("button", { name: "Back to now" }).click();
    await expect(page).not.toHaveURL(/history=/);
    // a first visit has missed nothing
    await expect(page.locator(".smart-visit")).toHaveCount(0);

    // a commit pushed while the page is open, Pat's: its map comes in without a reload, the image
    // known by two now (what it copies comes later)
    await page.evaluate(() => ((window as any).notReloaded = true));
    const copy = await commit(
      {
        branch: "main",
        commit_message: "Serve the API's description",
        actions: [{ action: "update", file_path: "Dockerfile", content: "FROM rust\nCOPY . .\nCOPY openapi.json /srv/openapi.json\nRUN cargo build --release -p api\n" }],
      },
      "pat",
    );
    await mapped(copy);
    await expect(card("image").locator(".smart-people > *")).toHaveCount(2);
    await expect(page.getByText(/is being mapped/)).toBeHidden();
    await expect(page.locator(".smart-facts > span")).toHaveText(["5 blocks", "4 links", "4 files in no block"]);
    expect(await page.evaluate(() => (window as any).notReloaded)).toBe(true);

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
    await expect(checks).toContainText("72.5% of its lines covered");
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
    // it is broken: its card says it, its details by what, and what depends on it waits
    await expect(card("api").locator(".smart-mark-tag")).toHaveText("Broken");
    await expect(card("api")).toContainText("2 tests fail");
    await expect(panel.locator(".broken-band")).toContainText("2 tests fail orders::create and 1 more");
    await expect(panel.getByRole("link", { name: "See the job" })).toHaveAttribute("href", `${web}/-/jobs/72`);
    await expect(card("image").locator(".smart-wait")).toHaveText("Waits on api");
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
    await expect(row(panel, "core")).toContainText(`since ${crates.slice(0, 7)}`);
    const told = panel.locator("section").filter({ has: page.getByRole("heading", { name: /^History/ }) });
    await expect(told.getByText("Added", { exact: true })).toBeVisible();
    await expect(told.getByText("Now uses core", { exact: true })).toBeVisible();
    await expect(told.getByRole("link", { name: "Add the crates" })).toHaveAttribute("href", `${web}/-/commit/${crates}`);
    // and opens the map of that day, where its history stays beside the map, to go from a day to
    // another (a phone has the words alone)
    await told.getByRole("button", { name: isMobile(page) ? /^All that changed on / : /^See the map on / }).click();
    await expect(page).toHaveURL(new RegExp(`[?&]history=${crates}`));
    if (!isMobile(page)) {
      const then = page.getByRole("complementary", { name: "api, history" });
      await expect(then).toContainText("The map shows this day");
      await expect(card("api")).toHaveAttribute("aria-pressed", "true");
      await page.getByRole("button", { name: "The change before" }).click();
      await expect(then).toContainText("It was not there on");
      await then.getByRole("button", { name: /^See the map on / }).click();
      await expect(page).toHaveURL(new RegExp(`[?&]history=${crates}`));
    }
    await page.getByRole("button", { name: "Back to now" }).click();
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
    await expect(coreCi).toContainText("25% of its lines covered");
    await expect(coreCi).toContainText("In 1 file · pipeline #5, of an earlier commit");
    await expect(coreCi).toContainText("12 tests passing");
    await expect(coreCi).toContainText("In 1 job · pipeline #5, of an earlier commit");

    // a job of several blocks that failed lights each, and breaks none
    await page.unroute(broken);
    await page.goto(`${web}/-/smart_view?view=all&block=api`);
    await expect(page.locator(".smart-panel").getByRole("button", { name: "CI failed" })).toBeVisible();
    await expect(page.locator(".smart-mark-tag, .smart-wait, .broken-band")).toHaveCount(0);

    // the blocks only one person knows, to share: one person made api's five commits; core's two
    // are too few to tell
    await page.goto(`${web}/-/smart_view?view=all`);
    await expect(card("api").locator(".smart-solo")).toHaveText("1 person");
    await expect(card("core").locator(".smart-solo")).toHaveCount(0);
    await tools.getByRole("button", { name: /^Known by one person: 1 block/ }).click();
    await expect(page).toHaveURL(/[?&]share=1\b/);
    const share = page.getByRole("region", { name: "To share" });
    await expect(share.getByRole("button", { name: "api", exact: true })).toBeVisible();
    await expect(share.getByRole("button", { name: "core", exact: true })).toHaveCount(0);

    // the map through its history, a commit at a time, then back to now
    await page.goto(`${web}/-/smart_view?view=all`);
    await tools.getByRole("button", { name: /^History/ }).click();
    await expect(page).toHaveURL(new RegExp(`[?&]history=${crates}`));
    const chapterNow = page.locator(".smart-history-chapter");
    await expect(chapterNow).toContainText("Add the crates");
    await expect(chapterNow).toContainText("Adds 2 blocks: api and core");
    await page.getByRole("button", { name: "The change before" }).click();
    await expect(page).toHaveURL(new RegExp(`[?&]history=${first}`));
    await expect(chapterNow).toContainText("The first map: 3 blocks and 2 links.");
    // a block chosen there: its history, the map still of then
    if (!isMobile(page)) {
      await card("image").click();
      await expect(page.getByRole("complementary", { name: "image, history" })).toBeVisible();
      await expect(page).toHaveURL(new RegExp(`[?&]history=${first}`));
      await page.keyboard.press("Escape");
      await expect(page.locator(".smart-panel")).toHaveCount(0);
    }
    await page.getByRole("button", { name: "Back to now" }).click();
    await expect(page).not.toHaveURL(/history=/);

    // full screen: the page in a window over the site, under its top bar, the site dimmed around it
    // and out of reach; its map as tall as the room left, and whole when a view's card opens above
    // it; left by the same button, Esc (a block chosen closes first) or a click around it
    const full = page.locator(".smart-view.full");
    const frame = page.locator(".smart-frame");
    const away = () => page.locator(".top-context").evaluate((n) => !!n.closest("[inert]"));
    const within = async () => {
      const w = await full.boundingBox();
      const f = await frame.boundingBox();
      return !!w && !!f && f.y + f.height <= w.y + w.height;
    };
    // the map of now is back once it has a block the first one had not
    await expect(card("core")).toBeVisible();
    // laid out for the room it has, its frame is a new one: measured once it stays
    let tall = 0;
    if (!isMobile(page))
      await expect(async () => {
        const height = (await frame.boundingBox())?.height;
        await page.waitForTimeout(200);
        expect(height).toBeGreaterThan(0);
        expect((await frame.boundingBox())?.height).toBe(height);
        tall = height!;
      }).toPass({ timeout: 10_000 });
    await tools.getByRole("button", { name: "Full screen" }).click();
    await expect(page.getByRole("dialog", { name: "Smart View" })).toBeVisible();
    expect((await full.boundingBox())!.y).toBeGreaterThan(0);
    await expect.poll(away).toBe(true);
    if (!isMobile(page)) {
      await expect.poll(async () => (await frame.boundingBox())?.height ?? 0).toBeGreaterThan(tall);
      await tools.getByRole("button", { name: /^Known by one person/ }).click();
      await expect(page.getByRole("region", { name: "To share" })).toBeVisible();
      await expect.poll(within).toBe(true);
      await tools.getByRole("button", { name: /^Known by one person/ }).click();
      await expect(page.getByRole("region", { name: "To share" })).toHaveCount(0);
    }
    // the keys stay in it
    for (let i = 0; i < 12; i++) await page.keyboard.press("Tab");
    expect(await page.evaluate(() => !document.activeElement || document.activeElement === document.body || !!document.activeElement.closest(".smart-view"))).toBe(true);
    await tools.getByRole("button", { name: "Exit full screen" }).click();
    await expect(full).toHaveCount(0);
    await expect.poll(away).toBe(false);
    await tools.getByRole("button", { name: "Full screen" }).click();
    if (!isMobile(page)) {
      await card("api").click();
      await expect(page.locator(".smart-panel")).toBeVisible();
      await page.keyboard.press("Escape");
      await expect(page.locator(".smart-panel")).toHaveCount(0);
      await expect(full).toBeVisible();
    }
    await page.keyboard.press("Escape");
    await expect(full).toHaveCount(0);
    await expect(tools.getByRole("button", { name: "Full screen" })).toBeFocused();
    await tools.getByRole("button", { name: "Full screen" }).click();
    await page.mouse.click(4, 4);
    await expect(full).toHaveCount(0);
    // Ctrl+K over it keeps its own Esc; going away from there gives the site back
    await tools.getByRole("button", { name: "Full screen" }).click();
    const search = page.getByRole("dialog", { name: "Search" });
    await page.keyboard.press("Control+k");
    await search.locator("input").fill(project.full_path);
    await page.keyboard.press("Escape");
    await expect(search).toHaveCount(0);
    await expect(full).toBeVisible();
    await page.keyboard.press("Control+k");
    await search.locator("input").fill(project.full_path);
    // its own row: until it comes, Enter searches the site for what was typed
    await expect(search.getByRole("option", { name: `${project.full_path}, Private` })).toBeVisible();
    await page.keyboard.press("Enter");
    await expect(page.locator(".smart-view")).toHaveCount(0);
    expect(await away()).toBe(false);
    await page.locator(".top-context").click();
    await expect(page.getByRole("menu")).toBeVisible();
    await page.keyboard.press("Escape");
    await page.goto(`${web}/-/smart_view?view=all`);

    // a visit after a commit not seen yet: said, and what it brought marked on the map
    const seen = { head: first, last: first, at: "2026-01-01T00:00:00Z" };
    await page.evaluate(([key, value]) => localStorage.setItem(key, value), [`forgust.smart-view.seen.${project.id}`, JSON.stringify(seen)]);
    await page.reload();
    await expect(page.locator(".smart-visit")).toContainText("1 change since your last visit: Adds 2 blocks: api and core");
    await expect(card("api")).toHaveClass(/\bmark-added\b/);
    await expect(card("app")).not.toHaveClass(/\bmark-added\b/);
    await page.locator(".smart-visit").getByRole("button", { name: "Show them" }).click();
    await expect(page).toHaveURL(new RegExp(`[?&]history=${crates}`));

    // what a change reaches, through others too; lit up when asked, among all the blocks (api is a
    // main part: it opens there, with its details)
    await page.goto(`${web}/-/smart_view?block=api`);
    await expect(part("api")).toHaveClass(/\bon\b/);
    const api2 = page.getByRole("complementary", { name: "api, details" });
    await expect(api2.getByText("It reaches 2 blocks: those that use it, and these:")).toBeVisible();
    await expect(row(api2, "app")).toContainText("through image");
    await api2.getByRole("button", { name: "Light them up" }).click();
    await expect(page).toHaveURL(/[?&]impact=1\b/);
    await expect(page.getByRole("radio", { name: /^All/ })).toBeChecked();
    await expect(card("app")).not.toHaveClass(/\bdim\b/);
    await expect(card("core")).toHaveClass(/\bdim\b/);

    // a correction, written into the project's assay.toml in the editor
    await api2.getByRole("button", { name: "Rename or describe" }).click();
    await api2.getByLabel("Name", { exact: true }).fill("API");
    await api2.getByRole("button", { name: "Write it in assay.toml" }).click();
    await expect(page).toHaveURL(new RegExp(`${web}/-/edit/main/assay.toml`));
    // the editor is CodeMirror: a line of the file is a line of it
    await expect(page.getByRole("textbox", { name: "File content" }).locator(".cm-line")).toContainText(["[blocks.api]", 'name = "API"']);

    // a file's page names its block and who to ask
    await page.goto(`${web}/-/blob/main/api/Cargo.toml`);
    await expect(page.locator(".block-chip")).toContainText("api");

    // a merge request draws what it changes and what it may break, lit up in the Smart View
    if (!isMobile(page)) {
      // beside the tree, a folder says what it is, what it needs (by the service its image runs as
      // too) and what uses it; one inside it, whose it is; the top, nothing
      const named = (where: Locator) => where.locator(".block-name > span");
      const folder = (name: string) => page.getByRole("region", { name, exact: true });
      const near = (name: string, label: string) => named(folder(name).locator(".fact").filter({ has: page.locator(".fact-label", { hasText: label }) }));
      await page.goto(`${web}/-/tree/main/core`);
      await expect(folder("core").getByRole("link", { name: "core", exact: true })).toHaveAttribute("href", `${web}/-/smart_view?block=core`);
      await expect(near("core", "Used by")).toHaveText(["api"]);
      const tree = page.locator("nav.file-tree");
      await tree.getByRole("treeitem", { name: "api", exact: true }).getByRole("link").click();
      await expect(near("api", "Needs")).toHaveText(["core", "PostgreSQL"]);
      await expect(folder("api")).toContainText("Serves the shop");
      await expect(folder("api")).not.toContainText("Part of");
      await page.goto(`${web}/-/tree/main/api/src`);
      await expect(folder("api")).toContainText("Part of");
      await page.goto(`${web}/-/tree/main`);
      await expect(page.locator(".files-pick")).toContainText("Pick a file in the tree");
      await expect(page.locator(".folder-block")).toHaveCount(0);

      // the contracts first, on the default branch: the image serves the API's description, core
      // compiles the .proto and runs the migrations; core's CODEOWNERS line names nobody who could
      // have an account
      const openapi = (paths: object, pet: object, schemas: object = {}) =>
        JSON.stringify({ openapi: "3.0.3", info: { title: "Shop", version: "1" }, paths, components: { schemas: { Pet: { type: "object", properties: pet }, ...schemas } } }, null, 2);
      const ok = { responses: { "200": { description: "ok" } } };
      const proto = (amount: number, refund: boolean) =>
        `syntax = "proto3";\npackage shop;\nservice Shop { rpc Pay(Payment) returns (Payment); }\nmessage Payment {\n  string id = 1;\n  int64 amount = ${amount};\n}\n${refund ? "message Refund { string id = 1; }\n" : ""}`;
      const init = "CREATE TABLE pets (id bigint PRIMARY KEY, tag text);\n";
      const contracts = await commit({
        branch: "main",
        commit_message: "Add the contracts",
        actions: [
          { action: "create", file_path: "openapi.json", content: openapi({ "/pets": { get: ok }, "/pets/{id}": { delete: ok } }, { id: { type: "integer" }, name: { type: "string" } }) },
          { action: "create", file_path: "proto/shop.proto", content: proto(2, true) },
          { action: "create", file_path: "core/build.rs", content: 'fn main() {\n    tonic_build::compile_protos("../proto/shop.proto").unwrap();\n}\n' },
          { action: "create", file_path: "schema.graphql", content: "type Query {\n  orders: [Order]\n}\ntype Order {\n  id: ID!\n}\n" },
          { action: "create", file_path: "core/migrations/0001_init.sql", content: init },
          { action: "create", file_path: "CODEOWNERS", content: "/core/ @\\nobody\n" },
        ],
      });
      await mapped(contracts);
      // then a branch: an operation removed and some added to the API's description; a message
      // gone from the .proto and a field numbered again; a GraphQL query and two types; six more
      // .proto files; migrations that drop a column, create a table and add a column, with a
      // statement assay does not read, and one already there changed; assay.toml says core connects
      // to the database
      const migrations = [
        {
          action: "create",
          file_path: "core/migrations/0002_owners.sql",
          content: "CREATE TABLE owners (id bigint PRIMARY KEY);\nALTER TABLE pets DROP COLUMN tag;\nALTER TABLE pets ADD COLUMN owner_id bigint;\nDO $$ BEGIN PERFORM 1; END $$;\n",
        },
        { action: "update", file_path: "core/migrations/0001_init.sql", content: "CREATE TABLE pets (id bigint PRIMARY KEY, tag text, name text);\n" },
      ];
      const head = await commit({
        branch: "more-core",
        start_branch: "main",
        commit_message: "More core",
        actions: [
          { action: "create", file_path: "core/src/more.rs", content: "pub fn g() {}\n" },
          { action: "update", file_path: "core/Cargo.toml", content: crate("core", '\n[dependencies]\nsqlx = "0.8"\n') },
          {
            action: "update",
            file_path: "openapi.json",
            content: openapi(
              { "/pets": { get: ok }, "/owners": { get: ok } },
              { id: { type: "integer" }, name: { type: "string" }, born: { type: "string" }, owner: { type: "integer" } },
              { Owner: { type: "object", properties: { id: { type: "integer" } } } },
            ),
          },
          { action: "update", file_path: "proto/shop.proto", content: proto(3, false) },
          {
            action: "update",
            file_path: "schema.graphql",
            content: "type Query {\n  orders: [Order]\n  order(id: ID!): Order\n}\ntype Order {\n  id: ID!\n}\ntype Money {\n  cents: Int\n}\ntype Total {\n  money: Money\n}\n",
          },
          ...[1, 2, 3, 4, 5, 6].map((i) => ({ action: "create", file_path: `proto/more${i}.proto`, content: `syntax = "proto3";\nmessage More${i} { string id = 1; }\n` })),
          ...migrations,
          { action: "update", file_path: "assay.toml", content: `${assayToml}\n[[links]]\nfrom = "core"\nto = "db"\nkind = "connects"\n` },
        ],
      });
      // created in the page, which first asks for its blocks while its map is being made: an answer
      // from before the map, that comes after it, is not what the page stays on
      await page.route(
        "**/merge_requests/*/blocks",
        async (route) => {
          const before = await route.fetch();
          await mapped(head, Number(/merge_requests\/(\d+)/.exec(route.request().url())?.[1]));
          await page.waitForTimeout(500);
          await route.fulfill({ response: before });
        },
        { times: 1 },
      );
      await page.goto(`${web}/-/merge_requests/new?source=more-core&target=main`);
      await page.getByRole("button", { name: "Create merge request" }).click();
      await page.waitForURL(/\/merge_requests\/\d+$/);
      const mr = { iid: Number(page.url().split("/").pop()) };
      const fact = (label: RegExp) => page.locator(".fact").filter({ has: page.locator(".fact-label", { hasText: label }) });
      // the blocks it changes, the most changed first
      await expect(fact(/^Blocks changed$/).locator(".block-chip-name")).toHaveText(["core", "core-migrations"]);
      // a name, where a link to it would stop the page; and the admin, who wrote them. Both are in
      // core/, which the CODEOWNERS line names
      const known = fact(/^Blocks changed$/).getByRole("group", { name: `Known by \\nobody, ${ADMIN}` });
      await expect(known).toHaveCount(2);
      await expect(known.first()).toBeVisible();

      // what no check sees, in the drawing's title and in the merge box, which lets it merge (the
      // image named after its logo's title, Docker)
      const drawn = page.getByRole("region", { name: "Smart View" });
      const box = page.getByRole("region", { name: "Merge readiness" });
      await expect(drawn.locator(".map-fact")).toHaveText(["May break Dockerimage", "Deletes data"]);
      await expect(box.getByRole("heading")).toHaveText("2 things to check");
      await expect(box).toContainText("Nothing blocks the merge");
      await expect(box.locator(".checks li.warn")).toHaveText(["May break Dockerimage", "Deletes data"]);

      // a row for each thing it reaches. A file that loses something, and the block that uses it
      const rows = drawn.locator(".map-row");
      await expect(rows).toHaveCount(3);
      const image = drawn.locator('[data-target="reads image"]');
      await expect(rows.nth(0).locator(".map-verb")).toHaveText("may break");
      await expect(image).toContainText("Still uses this file");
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
      const shop = drawn.locator(".map-rest .map-tile");
      await expect(shop.locator(".map-diff li")).toHaveText([`${removed}Payment.amount = 2`, `${removed}type Refund`, `${added}Payment.amount = 3`]);
      // core reads it and changes too: it goes along, and is not said to break
      await expect(shop.locator(".map-note")).toContainText("core, also changed here");

      // on a phone it comes right under the merge box, which has said what may break already
      await page.setViewportSize({ width: 390, height: 844 });
      await expect(page.locator(".readiness .map-card")).toBeVisible();
      await expect(page.locator(".map-card")).toHaveCount(1);
      await expect(drawn.locator(".map-fact")).toHaveCount(0);
      expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(390);
      await page.setViewportSize({ width: 1440, height: 900 });
      await expect(page.locator(".mr-main .map-card")).toBeVisible();
      await expect(page.locator(".readiness .map-card")).toHaveCount(0);

      // the same over the Smart View: in a sentence, then on the blocks, the others stepping back.
      // The data its migrations delete is their block's
      await drawn.getByRole("link", { name: "Smart View", exact: true }).click();
      const says = page.getByRole("region", { name: `What !${mr.iid} does` });
      const said = (verb: string) => says.locator(".smart-says-set").filter({ hasText: verb }).locator(".block-chip-name");
      await expect(said("Changes")).toHaveText(["core"]);
      await expect(said("May break")).toHaveText(["image"]);
      await expect(said("Deletes data in")).toHaveText(["core-migrations"]);
      const marked = { core: "Changed", "core-migrations": "Data deleted", image: "May break" };
      for (const [id, mark] of Object.entries(marked)) await expect(card(id).locator(".smart-mark-tag")).toHaveText(mark);
      for (const id of ["api", "app"]) await expect(card(id)).toHaveClass(/\bdim\b/);
      // the link that comes, and its arrowhead, as every line has
      await expect(page.locator(".smart-link-label")).toHaveText(["now uses"]);
      const heads = await page.locator("path.smart-link").evaluateAll((all) => all.map((p) => !!document.getElementById(/#([^'")]+)/.exec(p.getAttribute("marker-end") ?? "")?.[1] ?? "")));
      expect(heads).toEqual(Array(5).fill(true));
      // a block chosen from the sentence: what it does to it comes first, and who to ask
      await said("May break").click();
      const does = (id: string) => page.getByRole("complementary", { name: `${id}, details` }).locator(".smart-does");
      await expect(does("image").getByRole("heading")).toHaveText(`!${mr.iid} may break it`);
      await expect(does("image")).toContainText("It uses openapi.json");
      await expect(does("image").locator(".map-diff li")).toHaveText([`${removed}DELETE /pets/{id}`]);
      await expect(does("image").getByRole("button", { name: `Ask @${pat} to review` })).toBeVisible();
      // the image stays beside the details, not under them
      const side = (await page.locator(".smart-panel").boundingBox())!;
      const right = async () => {
        const at = (await card("image").boundingBox())!;
        return at.x + at.width;
      };
      await expect.poll(right).toBeLessThan(side.x);
      await said("Deletes data in").click();
      await expect(does("core-migrations").getByRole("heading")).toHaveText(`Changed by !${mr.iid}`);
      await expect(does("core-migrations")).toContainText("Deletes data: a revert does not bring it back");
      await expect(does("core-migrations").locator(".map-diff li")).toHaveText([`${removed}drop pets.tag`, `${added}create table owners`, `${added}add pets.owner_id`, "?1 statement not read"]);
      // and the block that runs them: the link that comes, and the file it reads, changed with it
      await said("Changes").click();
      await expect(does("core").getByRole("heading")).toHaveText(`Changed by !${mr.iid}`);
      await expect(does("core")).toContainText("Now connects to PostgreSQLdb");
      await expect(does("core")).toContainText("Uses shop.proto, also changed here");
      // on a phone, only the blocks it does something to
      await page.keyboard.press("Escape");
      await page.setViewportSize({ width: 390, height: 844 });
      await expect(page.locator(".smart-card .smart-name")).toHaveText(["image", "core", "core-migrations"]);
      expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(390);
      await page.setViewportSize({ width: 1440, height: 900 });
      // and back to the whole map
      await says.getByRole("button", { name: "Show the whole map" }).click();
      await expect(page).not.toHaveURL(/mr=/);
      await expect(page.locator(".smart-facts > span")).toHaveText(["6 blocks", "4 links", "8 files in no block"]);
      await expect(says).toHaveCount(0);
      // where what it may break stays amber, by whose change, until somebody who knows it approves
      await expect(card("image").locator(".smart-mark-tag")).toHaveText("May break");
      await expect(card("image").locator(".smart-files")).toHaveText("By your change");
      // and across the main part that holds it; the part it changes says who is changing it
      await page.getByRole("radio", { name: "Main parts" }).click();
      await expect(part("api")).toContainText("Your change may break it");
      await expect(part("core")).toContainText("You are changing it");
      await page.getByRole("radio", { name: /^All/ }).click();
      await card("image").click();
      const risk = page.getByRole("complementary", { name: "image, details" }).locator(".smart-risk");
      await expect(risk).toHaveText(`Your change may break it: More core (!${mr.iid}).`);
      await risk.getByRole("link", { name: "More core" }).click();
      await expect(page).toHaveURL(new RegExp(`smart_view\\?mr=${mr.iid}&block=image$`));
      await expect(does("image").getByRole("heading")).toHaveText(`!${mr.iid} may break it`);

      // elsewhere a line says it: in the list, what it changes most, then what it may break and
      // deletes; in its diff, under the operation the API loses, who still uses it
      const line = page.locator(".mr-row", { hasText: "More core" }).locator(".mr-line");
      await page.goto(`${web}/-/merge_requests`);
      await expect(line).toContainText("core+1");
      await expect(line.locator(".state")).toHaveText(["May break Dockerimage", "Deletes data"]);
      expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(0);
      await page.getByRole("link", { name: "More core" }).click();
      await page.getByRole("link", { name: /^Changes/ }).click();
      const still = page.locator(".diff-said");
      await expect(still).toHaveText(/^Dockerimage still uses this file.* knows it$/);
      await page.getByRole("button", { name: "Split" }).click();
      await expect(page.locator(".diff-line.pair").first()).toBeVisible();
      await expect(still).toHaveCount(1);
      await page.getByRole("button", { name: "Unified" }).click();
      await page.goto(`${web}/-/merge_requests/${mr.iid}`);

      // asked from the drawing, Pat is a reviewer: it waits for them
      await image.getByRole("button", { name: `Ask @${pat} to review` }).click();
      await expect(page.getByText("Asked to review")).toBeVisible();
      await expect(fact(/^Reviewers$/)).toContainText(pat);
      await expect(image).toContainText(`Waiting for @${pat}`);
      await expect(image.getByRole("button")).toHaveCount(0);

      // a push while a comment is written: both stay, the new version mapped, all without a reload
      await page.evaluate(() => ((window as any).notReloaded = true));
      const comment = page.getByRole("textbox", { name: "Comment" });
      await comment.fill("What of the old image?");
      const push = (n: number, actions: object[] = []) =>
        commit({
          branch: "more-core",
          commit_message: `Count to ${n}`,
          actions: [{ action: "update", file_path: "core/src/more.rs", content: `pub fn g() -> u8 {\n    ${n}\n}\n` }, ...actions],
        });
      await mapped(await push(1), mr.iid);
      await expect(page.locator(".mr-route")).toContainText("2 commits");
      await expect(drawn.locator(".map-fact")).toHaveText(["May break Dockerimage", "Deletes data"]);
      // another push, which takes the migrations back: what is said is of this version
      await mapped(await push(2, [{ action: "delete", file_path: migrations[0].file_path }, { action: "update", file_path: migrations[1].file_path, content: init }]), mr.iid);
      await expect(page.locator(".mr-route")).toContainText("3 commits");
      await expect(drawn.locator(".map-fact")).toHaveText(["May break Dockerimage"]);
      await expect(box.getByRole("heading")).toHaveText("May break Dockerimage");
      await expect(box).toContainText("Does not block the merge");
      await expect(comment).toHaveValue("What of the old image?");
      expect(await page.evaluate(() => (window as any).notReloaded)).toBe(true);

      // Pat knows the image: once they approved, nothing says that it may break
      const approval = await pats.post(`/api/v1/projects/${project.id}/merge_requests/${mr.iid}/approve`, { headers: patCsrf });
      expect(approval.ok(), await approval.text()).toBeTruthy();
      await expect(image).toContainText(`Approved by @${pat}`);
      await expect(drawn.locator(".map-fact")).toHaveText(["Changes 9 APIs"]);
      await expect(box.getByRole("heading")).toHaveText("Ready to merge");
      // nor in the list
      await page.goto(`${web}/-/merge_requests`);
      await expect(named(line)).toHaveText(["core"]);
      await expect(line.locator(".state")).toHaveCount(0);
      await page.goBack();

      // nor on the map, where the image steps back
      await drawn.getByRole("link", { name: "Smart View", exact: true }).click();
      await expect(said("Changes")).toHaveText(["core"]);
      await expect(said("May break")).toHaveCount(0);
      await expect(card("core")).not.toHaveClass(/\bdim\b/);
      await expect(card("image")).toHaveClass(/\bdim\b/);
      await page.goto(`${web}/-/smart_view?mr=${mr.iid}&block=image`);
      await expect(does("image")).toContainText(`Approved by @${pat}`);

      // an assay.toml that cannot be read, pushed while the page is open: what merging it does is
      // said in the merge box, in the drawing's place with what to fix, and over the map, whose own
      // the project keeps
      const write = (n: number, content: string) => push(n, [{ action: "update", file_path: "assay.toml", content }]);
      await page.goto(`${web}/-/merge_requests/${mr.iid}`);
      await expect(drawn.locator(".map-fact")).toHaveText(["Changes 9 APIs"]);
      await mapped(await write(3, `${assayToml}\n[rules]\n`), mr.iid);
      await expect(box.getByRole("heading")).toHaveText("Breaks the Smart View");
      await expect(box).toContainText("Does not block the merge");
      await expect(drawn.locator(".map-fact")).toHaveText(["Breaks the Smart View"]);
      const why = "assay.toml has an error, so nothing is mapped until it is fixed: unknown field rules";
      await expect(drawn).toContainText(why);
      await drawn.getByRole("link", { name: "Smart View", exact: true }).click();
      await expect(says).toContainText("Breaks the Smart View");
      await expect(page.getByRole("alert")).toContainText(why);
      await says.getByRole("button", { name: "Show the whole map" }).click();
      await expect(page.locator(".smart-facts > span")).toHaveText(["6 blocks", "4 links", "8 files in no block"]);
      // gone once it reads again
      await page.goto(`${web}/-/merge_requests/${mr.iid}`);
      await expect(box.getByRole("heading")).toHaveText("Breaks the Smart View");
      await mapped(await write(4, assayToml), mr.iid);
      await expect(box.getByRole("heading")).toHaveText("May break Dockerimage");
      await expect(drawn).not.toContainText("assay.toml has an error");
    }
  } finally {
    await asPat?.dispose();
    await remove();
    if (patId) await api("delete", `/admin/users/${patId}`);
  }
});

test("what is broken: on its pipeline with who to ask, on the map and the Overview, and first on the Home of who knows it", async ({ page, browser }) => {
  test.setTimeout(120_000);
  const tag = `e2e-broken-${Date.now() % 100000}`;
  const pat = `pat-${Date.now() % 100000}`;
  const job = (name: string, report: boolean) =>
    `  ${name}:\n    paths: ["${name}/**"]\n    runs-on: [${tag}]\n    steps: [{ run: make test }]\n${report ? "    artifacts: { when: always, reports: { junit: report.xml } }\n" : ""}`;
  const { project, web, api, remove } = await freshProject(page, "broken", {
    "api/package.json": '{ "name": "api" }\n',
    "api/index.js": "export const f = 1;\n",
    "worker/go.mod": "module example.com/worker\n\ngo 1.23\n",
    "worker/retry.go": "package worker\n",
    "worker/retry_test.go": "package worker\n",
    CODEOWNERS: `/worker/ @${pat}\n`,
    ".forgust/workflows/ci.yml": `on: push\ndefaults: { image: alpine }\njobs:\n${job("api", false)}${job("worker", true)}`,
  });
  const asPat = await browser.newContext({ baseURL: E2E_URL, storageState: { cookies: [], origins: [] } });
  let patId: number | null = null;
  let fake: FakeForgustRunner | null = null;
  try {
    // Pat, named for the worker
    const password = `${pat}-Pass-2026!`;
    patId = (await api("post", "/admin/users", { username: pat, email: `${pat}@example.com`, password })).id;
    await api("post", `/projects/${project.id}/members`, { username: pat, access_level: "developer" });
    expect((await asPat.request.post("/api/v1/auth/login", { data: { login: pat, password } })).ok()).toBeTruthy();
    await api("put", `/projects/${project.id}/smart_view`, { enabled: true });
    await expect.poll(async () => (await api("get", `/projects/${project.id}/repository/map`)).map?.blocks.length, { timeout: 30_000 }).toBe(3);

    // its tests fail; api's job passes
    const runner = await api("post", `/projects/${project.id}/runners`, { description: tag, tags: [tag], run_untagged: false });
    fake = await FakeForgustRunner.start(page.request, E2E_URL, runner.token);
    const report = `<testsuite name="worker" tests="2" failures="1"><testcase classname="worker" name="TestRetry" file="worker/retry_test.go"/><testcase classname="worker" name="TestRetryBackoff" file="worker/retry_test.go"><failure>2s, want 4s</failure></testcase></testsuite>`;
    const jobs = { api: 0, worker: 0 };
    for (let i = 0; i < 2; i++) {
      const j = await fake.next();
      jobs[j.name as keyof typeof jobs] = j.id;
      if (j.name === "worker") await fake.upload(j, "junit", Buffer.from(report));
      await fake.finish(j, j.name === "worker" ? "failed" : "success");
    }

    // the pipeline's page says it once the report is read, without a reload, and who to ask
    await page.goto(`${web}/-/pipelines/1`);
    const card = page.getByRole("region", { name: "What is broken" });
    await expect(card.getByRole("heading")).toHaveText("worker is broken");
    await expect(card).toContainText("1 test fails: TestRetryBackoff");
    await expect(card.getByRole("link", { name: "worker", exact: true })).toHaveAttribute("href", `${web}/-/smart_view?block=worker`);
    expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(0);
    // on its job's page too
    await page.goto(`${web}/-/jobs/${jobs.worker}`);
    await expect(card.getByRole("heading")).toHaveText("worker is broken");
    // asked in an issue that says what fails, to send or to complete
    await card.getByRole("link", { name: `Ask ${pat}` }).click();
    await expect(page.getByLabel("Title")).toHaveValue("worker is broken");
    const asked = page.getByRole("textbox", { name: "Description" });
    await expect(asked).toHaveValue(new RegExp(`^@${pat}, can you have a look\\? 1 test of \\*\\*worker\\*\\* fails in \\[worker\\]\\(http.*/-/jobs/${jobs.worker}\\):\\n\\n- `));
    await expect(asked).toHaveValue(/`TestRetryBackoff`$/);

    // on the main parts, its part says it with who to ask: first on a phone
    await page.goto(`${web}/-/smart_view`);
    const part = page.locator('.part-card[data-part="worker"]');
    await expect(part).toContainText("1 test fails");
    await expect(part).toContainText(`Ask ${pat}`);
    if (isMobile(page)) await expect(page.locator(".part-card").first()).toHaveAttribute("data-part", "worker");
    // among all the blocks, its card alone says it: first on a phone, where nothing draws it
    await page.getByRole("radio", { name: /^All/ }).click();
    await expect(page.locator(".smart-mark-tag")).toHaveText(["Broken"]);
    await expect(page.locator('.smart-card[data-id="worker"]')).toContainText("1 test fails");
    if (isMobile(page)) await expect(page.locator(".smart-name").first()).toHaveText("worker");

    // the Overview says it where it says how the branch is, with who to ask
    await page.goto(web);
    const where = page.getByRole("region", { name: "Status", exact: true });
    await expect(where).toContainText("1 test failed in pipeline #1, its last run");
    await expect(where.getByRole("link", { name: "worker", exact: true })).toHaveAttribute("href", `${web}/-/smart_view?block=worker`);
    await expect(where.getByRole("link", { name: `Ask ${pat}` })).toBeVisible();
    // the code's card shows the root's files, its main parts a click away: what is broken first,
    // across, with who to ask; the choice is kept
    const code = page.getByRole("region", { name: "Code" });
    await expect(code.getByRole("radio", { name: "Files" })).toBeChecked();
    await code.getByRole("radio", { name: "Main parts" }).click();
    await expect(code.locator(".part-row.bad")).toContainText("worker1 test fails");
    await expect(code.locator(".part-row.bad").getByRole("link", { name: `Ask ${pat}` })).toBeVisible();
    await expect(code.locator(".part-row")).toHaveCount(2);
    expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(0);
    await page.reload();
    await expect(code.getByRole("radio", { name: "Main parts" })).toBeChecked();

    // Pat knows that part: it comes first of what waits for them; nobody else is told
    const home = await asPat.newPage();
    await home.goto("/");
    const next = home.getByRole("region", { name: "Waiting for you" });
    await expect(next.getByRole("heading")).toHaveText("worker is broken");
    await expect(next).toContainText("You know this part");
    await expect(next).toContainText("1 test failed in pipeline #1, its last run");
    await next.getByRole("link", { name: "See what failed" }).click();
    await expect(home).toHaveURL(new RegExp(`${web}/-/pipelines/1$`));
    // nor are they told to ask anyone
    await expect(home.getByRole("region", { name: "What is broken" }).getByRole("link", { name: /^Ask / })).toHaveCount(0);

    // run again, it passes: nothing is broken any more, on pages left open
    await api("post", `/projects/${project.id}/jobs/${jobs.worker}/retry`);
    await fake.finish(await fake.next(), "success");
    await expect(home.getByRole("region", { name: "What is broken" })).toHaveCount(0);
    await expect(code.locator(".part-row.bad")).toHaveCount(0);
    await expect(code.locator(".part-row")).toHaveCount(2);
  } finally {
    fake?.close();
    await asPat.close();
    await remove();
    if (patId) await api("delete", `/admin/users/${patId}`);
  }
});
