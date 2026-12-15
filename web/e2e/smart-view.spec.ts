import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import type { Locator } from "@playwright/test";
import { test, expect, freshProject, isMobile } from "./fixtures";

// The Smart View: a project's code as blocks, what each needs, and who to ask. A job of
// Forgust's maps the code with the assay image; here a runner of the test's takes it and
// uploads what assay writes for these files (`assay report`, kept beside this file). The
// instance's Smart View runner tags are changed for the run, then put back.
const REPORT = JSON.parse(readFileSync(join(dirname(fileURLToPath(import.meta.url)), "smart-view-report.json"), "utf8"));

test("the Smart View maps the code into blocks and tells what each needs", async ({ page }) => {
  const tag = `e2e-map-${Date.now() % 100000}`;
  let before: any = null;
  let runnerId: number | null = null;
  let patId: number | null = null;
  const { project, web, api, remove } = await freshProject(page, "map", {
    "Cargo.toml": '[workspace]\nmembers = ["api", "core"]\n',
    Dockerfile: "FROM rust\nCOPY . .\nRUN cargo build --release -p api\n",
    "compose.yml": "services:\n  app:\n    build: .\n    depends_on: [db]\n  db:\n    image: postgres:17\n",
    "README.md": "# Map\n",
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
    await api("put", `/projects/${project.id}/smart_view`, { enabled: true });
    await page.reload();
    await expect(page.getByText("The code is being mapped by")).toBeVisible();
    // the runner takes the map job waiting
    const takeJob = async () => {
      let job: any = null;
      for (let i = 0; i < 40 && !job; i++) {
        const r = await page.request.post("/api/v4/jobs/request", { data: { token: runner.token, system_id: tag, info: { version: "19.5.3", executor: "docker" } } });
        if (r.status() === 201) job = await r.json();
        else await page.waitForTimeout(250);
      }
      expect(job, "the map job").toBeTruthy();
      expect(JSON.stringify(job.steps)).toContain("assay report");
      return job;
    };
    // and uploads what assay writes for its commit: the default branch's map, with what its
    // commits changed to it (`history`)
    const mapJob = async (history: (sha: string) => any) => {
      const job = await takeJob();
      expect(JSON.stringify(job.steps)).toContain("--history");
      const sha: string = job.git_info.sha;
      const report = { ...REPORT, commit: sha, map: { ...REPORT.map, commit: sha }, history: history(sha) };
      const up = await page.request.post(`/api/v4/jobs/${job.id}/artifacts?artifact_type=smart_view&artifact_format=raw`, {
        headers: { "JOB-TOKEN": job.token },
        multipart: { file: { name: "assay-report.json", mimeType: "application/json", buffer: Buffer.from(JSON.stringify(report)) } },
      });
      expect(up.status()).toBe(201);
      expect((await page.request.put(`/api/v4/jobs/${job.id}`, { data: { token: job.token, state: "success", exit_code: 0 } })).status()).toBe(200);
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
    expect((await page.request.put(`/api/v4/jobs/${failed.id}`, { data: { token: failed.token, state: "failed", exit_code: 1, output: { bytesize: 0 } } })).status()).toBe(200);
    const unmapped = page.getByRole("alert").filter({ hasText: "could not be mapped" });
    await expect(unmapped).toContainText(`The commit ${failed.git_info.sha.slice(0, 8)} could not be mapped (pipeline #`);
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

    // a merge request lists the blocks it changes, lit up in the Smart View
    if (!isMobile(page)) {
      await api("post", `/projects/${project.id}/repository/commits`, {
        branch: "more-core",
        start_branch: "main",
        commit_message: "More core",
        actions: [
          { action: "create", file_path: "core/src/more.rs", content: "pub fn g() {}\n" },
          { action: "update", file_path: "core/Cargo.toml", content: crate("core", '\n[dependencies]\nsqlx = "0.8"\n') },
        ],
      });
      const mr = await api("post", `/projects/${project.id}/merge_requests`, { source_branch: "more-core", title: "More core" });
      // its head's job carries its base, which assay compares the contracts with: the runner
      // uploads what assay writes, an operation removed and some added to the API's description,
      // read by the app; a message gone from a .proto and a field numbered again; a GraphQL query
      // and two types
      const job = await takeJob();
      expect(JSON.stringify(job.steps)).not.toContain("--history");
      const base = job.variables.find((v: any) => v.key === "ASSAY_BASE")?.value;
      expect(base, "its base").toBe((await api("get", `/projects/${project.id}/repository/commits?ref_name=main`))[0].id);
      const head: string = job.git_info.sha;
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
      // and six more files: the Smart View's banner names eight, then counts the others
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
      patId = (await api("post", "/admin/users", { username: pat, email: `${pat}@example.com`, password: `${pat}-Pass-2026!` })).id;
      await api("post", `/projects/${project.id}/members`, { username: pat, access_level: "developer" });
      const wrote = { name: "Pat", email: `${pat}@example.com`, commits: 3, last: "2026-11-23" };
      const mapped = REPORT.map.blocks.map((b: any) => (b.id === "app" ? { ...b, people: [wrote] } : b));
      const report = {
        ...REPORT,
        commit: head,
        map: { ...REPORT.map, commit: head, blocks: mapped, links: [...REPORT.map.links, connects] },
        base: { commit: base, contracts, migrations },
      };
      const up = await page.request.post(`/api/v4/jobs/${job.id}/artifacts?artifact_type=smart_view&artifact_format=raw`, {
        headers: { "JOB-TOKEN": job.token },
        multipart: { file: { name: "assay-report.json", mimeType: "application/json", buffer: Buffer.from(JSON.stringify(report)) } },
      });
      expect(up.status()).toBe(201);
      expect((await page.request.put(`/api/v4/jobs/${job.id}`, { data: { token: job.token, state: "success", exit_code: 0 } })).status()).toBe(200);
      await page.goto(`${web}/-/merge_requests/${mr.iid}`);
      const blocks = page.locator(".fact").filter({ has: page.locator(".fact-label", { hasText: /^Blocks$/ }) });
      await expect(blocks.getByRole("link", { name: "core", exact: true })).toBeVisible();
      await expect(blocks).toContainText("2 files");
      const changes = page.locator(".fact").filter({ has: page.locator(".fact-label", { hasText: /^Map changes$/ }) });
      // the link first: the contracts, however many, come after the blocks and links
      await expect(changes.locator(".fact-value > div").first()).toHaveText("core now connects to db");
      // then the database, a row a change, what goes first (marked), before the contracts
      const db = changes.locator(".fact-value > div").nth(1);
      await expect(db.locator(".map-change-head")).toHaveText("Database db/migrations");
      await expect(db.locator("li")).toHaveText(["Drops the column pets.tag", "Creates the table owners", "Adds the column pets.owner_id"]);
      await expect(db.locator("li.away")).toHaveCount(1);
      await expect(db).toContainText("1 statement not read");
      await expect(db).toContainText("Run by db");
      // eleven entries, eight shown: the migration changed is told all the same
      await expect(changes).toContainText("and 3 more");
      // the others on asking
      await expect(changes).not.toContainText("proto/more6.proto");
      await changes.getByRole("button", { name: "and 3 more" }).click();
      await expect(changes).toContainText("proto/more6.proto");
      await expect(changes.getByRole("button", { name: "and 3 more" })).toHaveCount(0);
      await expect(changes.locator(".migrations-alert")).toHaveText("Changes the migration 0001_init.sql already there: a database that ran it does not run it again");
      // what it changes to the API: its kind and file, a row a change, removals first (marked), and
      // who reads it
      const contract = (path: string) => changes.locator(".map-change").filter({ has: page.locator(".map-change-head", { hasText: path }) });
      await expect(contract("api/openapi.json").locator(".map-change-head")).toHaveText("OpenAPI api/openapi.json");
      await expect(contract("api/openapi.json").locator("li")).toHaveText(["Removes DELETE /pets/{id}", "Adds GET /owners", "Adds the schema Owner and 2 fields"]);
      await expect(contract("api/openapi.json").locator("li.away")).toHaveCount(1);
      await expect(contract("api/openapi.json")).toContainText("Read by app");
      // a .proto's messages and a GraphQL schema's types are types
      await expect(contract("proto/shop.proto").locator("li")).toHaveText(["Removes the type Refund", "Removes the field Payment.amount = 2", "Adds the field Payment.amount = 3"]);
      await expect(contract("proto/shop.proto")).toContainText("Read by core");
      await expect(contract("schema.graphql").locator("li")).toHaveText(["Adds query order", "Adds 2 types"]);
      // the blocks that read a file it takes something from, a row each file, core though it changes
      // it too; the merge box counts them, a warning that blocks nothing
      const readers = page.locator(".mr-readers li");
      await expect(readers).toHaveCount(2);
      await expect(readers.first()).toContainText("app reads api/openapi.json, which loses DELETE /pets/{id}.");
      await expect(readers.first()).toContainText(`Known by ${pat}`);
      await expect(readers.nth(1)).toContainText("core reads proto/shop.proto, which loses the type Refund and 1 more.");
      await expect(readers.nth(1)).toContainText("this changes it too");
      const told = page.locator(".ready-card .checks li.warn", { hasText: "read a file" });
      await expect(told).toContainText("2 blocks read a file that loses something");
      await told.getByRole("button", { name: "See" }).click();
      await expect(page.locator("#mr-readers")).toBeInViewport();
      // asked from the card, Pat is a reviewer: the card offers nobody else
      await readers.first().getByRole("button", { name: `Ask @${pat} to review` }).click();
      await expect(page.getByText("Asked to review")).toBeVisible();
      await expect(page.locator(".fact").filter({ has: page.locator(".fact-label", { hasText: /^Reviewers$/ }) })).toContainText(pat);
      await expect(page.locator(".mr-readers button")).toHaveCount(0);
      await blocks.getByRole("link", { name: "See them in the Smart View" }).click();
      // the blocks it changes, then the contracts, a row each: eight, then the others counted
      await expect(page.locator(".smart-mr")).toContainText("changes 1 block: core");
      const banner = page.locator(".smart-mr-contracts li");
      await expect(banner.first()).toHaveText("OpenAPI api/openapi.json read by app");
      await expect(banner.nth(7)).toHaveText("Protobuf proto/more5.proto added");
      await expect(banner.last()).toHaveText("and 1 more contract");
      await expect(page.locator(".smart-mr")).not.toContainText("more6");
      // the app reads it: lit up beside core, though unchanged
      await expect(card("app")).not.toHaveClass(/\bdim\b/);
      await expect(card("core")).not.toHaveClass(/\bdim\b/);
      await expect(card("db")).toHaveClass(/\bdim\b/);
    }
  } finally {
    if (before) await api("put", "/admin/smart_view", before);
    if (runnerId) await api("delete", `/runners/${runnerId}`);
    await remove();
    if (patId) await api("delete", `/admin/users/${patId}`);
  }
});
