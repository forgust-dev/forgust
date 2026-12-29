import { test, expect, P, SEED, at, isMobile, csrfHeaders, freshProject } from "./fixtures";
import { E2E_URL, FakeForgustRunner } from "./forgust-runner";

test("pipelines list, graph and a job log with sections", async ({ page }) => {
  await page.goto(`${P}/-/pipelines`);
  const row = page.locator(".pipeline-row").filter({ hasText: "main" }).last();
  await expect(row).toBeVisible();
  // on a phone, an issue's row: its state's icon at the left, its title whole
  await expect(row.locator(".status-badge")).toBeVisible({ visible: !isMobile(page) });
  if (isMobile(page)) await expect(row.locator(".row-icon").getByRole("img")).toBeVisible();
  await row.locator(".row-title").click();
  await at(page, new RegExp(`^${P}/-/pipelines/\\d+$`));
  const graph = page.getByRole("list", { name: "Pipeline graph" });
  await expect(graph.locator(`.job-card[data-job="build"]`)).toBeVisible();
  // a name too long for its card ends in "…"
  const name = graph.getByRole("link", { name: "build" });
  await expect(name).toHaveCSS("text-overflow", "ellipsis");
  await expect(name).toHaveCSS("display", "block");
  await expect(graph.locator(`.job-card[data-job="build"]`).getByRole("img", { name: "passed" })).toBeVisible();
  await expect(graph.locator(`.job-card[data-job="test"]`).getByRole("img", { name: "pending" })).toBeVisible();

  await graph.getByRole("link", { name: "build" }).click();
  await at(page, new RegExp(`^${P}/-/jobs/\\d+$`));
  await expect(page.locator(".log-header", { hasText: "Executing \"step_script\"" })).toBeVisible();
  // its state is said once, beside its name
  const pane = page.getByRole("region", { name: "Job build" });
  await expect(pane.getByText("passed", { exact: true })).toHaveCount(1);
  await expect(page.locator(".log-line", { hasText: "Compiling shop" })).toBeVisible();
  // colors come through as styles, not escape codes
  await expect(page.locator(".log-body")).not.toContainText("[32;1m");
  await expect(page.locator(".log-header", { hasText: "Preparing environment" }).locator(".log-took")).toHaveText("2s");
  // collapse a section
  await page.locator(".log-header", { hasText: "step_script" }).getByRole("button").click();
  await expect(page.locator(".log-line", { hasText: "Compiling shop" })).toHaveCount(0);
  await expect(page.locator(".log-line", { hasText: "Job succeeded" })).toBeVisible();
  // long lines wrap, unless asked to stay whole; the choice is kept
  const wrap = page.locator(".log-bar").getByRole("button", { name: "Wrap" });
  await expect(wrap).toHaveAttribute("aria-pressed", "true");
  await expect(page.locator(".log-text").first()).toHaveCSS("white-space", "pre-wrap");
  await wrap.click();
  await expect(page.locator(".log-text").first()).toHaveCSS("white-space", "pre");
  await page.reload();
  await expect(wrap).toHaveAttribute("aria-pressed", "false");
});

test("what runs counts its time by itself", async ({ page }) => {
  // the last one on main, as if a job of yesterday's had been run again and it had lasted 83
  // seconds in all; the answer itself never changes
  const ago = (secs: number) => new Date(Date.now() - secs * 1000).toISOString();
  const running = { status: "running", started_at: ago(83), finished_at: null, duration: 83 };
  await page.route(/\/api\/v1\/projects\/\d+\/pipelines\/\d+$/, async (route) => {
    const response = await route.fetch();
    const p = await response.json();
    await route.fulfill({ response, json: { ...p, ...running, started_at: ago(86_400), counts_from: running.started_at, jobs: p.jobs.map((j: { name: string }) => (j.name === "build" ? { ...j, ...running } : j)) } });
  });
  await page.goto(`${P}/-/pipelines`);
  await page.locator(".pipeline-row").filter({ hasText: "main" }).last().locator(".row-title").click();
  const took = page.locator(".facts-bar > div", { has: page.locator("dt", { hasText: /^Duration$/ }) }).locator("dd");
  await expect(took).toHaveText(/1m (2[3-9]|[3-5]\d)s$/);
  const first = await took.innerText();
  await expect(took).not.toHaveText(first);
  await expect(page.locator(`.job-card[data-job="build"]`)).toContainText(/1m \d+s/);
});

test("a pipeline leads to its merge request, a job sits under its pipeline", async ({ page }) => {
  await page.goto(`${P}/-/pipelines`);
  const row = page.locator(".pipeline-row").filter({ has: page.getByRole("link", { name: SEED.feature, exact: true }) });
  await row.first().locator(".row-title").click();
  await at(page, new RegExp(`^${P}/-/pipelines/\\d+$`));
  const iid = new URL(page.url()).pathname.split("/").pop();
  // a job's crumbs: its pipeline, then its name
  await page.getByRole("list", { name: "Pipeline graph" }).getByRole("link", { name: "build" }).click();
  await at(page, new RegExp(`^${P}/-/jobs/\\d+$`));
  if (!isMobile(page)) {
    await expect(page.locator(".breadcrumbs").getByRole("link", { name: `#${iid}`, exact: true })).toBeVisible();
    await expect(page.locator(".breadcrumbs")).toContainText("build");
  }
  // the branch's open merge request, from the pipeline's head (the job's too)
  await page.getByRole("link", { name: /^Merge request !\d+: Checkout with discounts$/ }).click();
  await at(page, new RegExp(`^${P}/-/merge_requests/\\d+$`));
  await expect(page.getByRole("heading", { name: /Checkout with discounts/ })).toBeVisible();
});

test("run a pipeline, in a window over the list", async ({ page }) => {
  const run = page.getByRole("dialog", { name: "Run pipeline" });
  await page.goto(`${P}/-/pipelines`);
  const status = page.getByRole("navigation", { name: "Status" }).getByRole("button", { name: "Canceled" });
  await status.click();
  // in the address: a reload keeps it
  await expect(page).toHaveURL(/\/-\/pipelines\?status=canceled$/);
  await page.reload();
  await expect(status).toHaveAttribute("aria-pressed", "true");
  await page.getByRole("link", { name: "Run pipeline" }).first().click();
  await expect(run).toBeVisible();
  await at(page, new RegExp(`^${P}/-/pipelines/new$`));
  // closed, the list is as it was, what it was filtered by too
  await run.getByRole("button", { name: "Cancel" }).click();
  await expect(run).toHaveCount(0);
  await at(page, new RegExp(`^${P}/-/pipelines$`));
  await expect(status).toHaveAttribute("aria-pressed", "true");

  // by its address, for a branch: closed, the list
  await page.goto(`${P}/-/pipelines/new?ref=${encodeURIComponent(SEED.feature)}`);
  await expect(run.getByRole("combobox")).toContainText(SEED.feature);
  await page.keyboard.press("Escape");
  await expect(run).toHaveCount(0);
  await at(page, new RegExp(`^${P}/-/pipelines$`));

  await page.getByRole("link", { name: "Run pipeline" }).first().click();
  await run.getByRole("button", { name: "Add a variable" }).click();
  await run.getByLabel("Variable name").fill("E2E");
  await run.getByLabel("Variable value").fill("1");
  await run.getByRole("button", { name: "Run pipeline" }).click();
  await at(page, new RegExp(`^${P}/-/pipelines/\\d+$`));
  await expect(page.locator(".status-badge").first()).toContainText("Pending");
  // cancel it again
  await page.getByRole("button", { name: "Cancel", exact: true }).click();
  await expect(page.locator(".status-badge").first()).toContainText("Canceled");
  // Back is the list, not the window that is done
  await page.goBack();
  await at(page, new RegExp(`^${P}/-/pipelines$`));
  await expect(run).toHaveCount(0);
});

test("run a workflow with its inputs, each by its type", async ({ page }) => {
  const deploy = `name: Deploy
on:
  manual:
    inputs:
      target: { type: choice, options: [staging, production], required: true, description: Where it goes }
      dry-run: { type: boolean, default: true }
      replicas: { type: number }
      note: { description: Said in the log }
      region: { default: eu }
      suffix: { type: choice, options: ["", "-rc"], required: true }
defaults: { image: alpine }
jobs:
  go: { steps: [{ run: "deploy \${{ inputs.target }} \${{ inputs.dry-run }} [\${{ inputs.replicas }}]" }] }
`;
  const docs = "name: Docs\non: manual\ndefaults: { image: alpine }\njobs:\n  docs: { steps: [{ run: make docs }] }\n";
  const { project, web, api, remove } = await freshProject(page, "run-inputs", {
    ".forgust/workflows/deploy.yml": deploy,
    ".forgust/workflows/docs.yml": docs,
  });
  try {
    // another branch, where one of the targets is not one
    await api("post", `/projects/${project.id}/repository/commits`, {
      branch: "preview",
      start_branch: "main",
      commit_message: "Other targets",
      actions: [{ action: "update", file_path: ".forgust/workflows/deploy.yml", content: deploy.replace("production]", "preview]") }],
    });
    await page.goto(`${web}/-/pipelines/new`);
    const run = page.getByRole("dialog", { name: "Run pipeline" });
    const go = run.getByRole("button", { name: "Run pipeline" });
    const pick = async (field: string, option: string) => {
      await run.getByRole("combobox", { name: field }).click();
      await page.getByRole("option", { name: option, exact: true }).click();
    };
    // the first workflow and its inputs; what must be chosen is waited for
    await expect(run.getByRole("combobox", { name: "Workflow" })).toContainText("Deploy");
    await expect(run.getByText("Where it goes")).toBeVisible();
    await expect(run.getByRole("checkbox", { name: "dry-run" })).toBeChecked();
    await expect(go).toBeDisabled();
    await pick("target", "production");
    // an empty option is a choice as another
    await expect(go).toBeDisabled();
    await pick("suffix", '""');
    await expect(go).toBeEnabled();
    await run.getByRole("checkbox", { name: "dry-run" }).uncheck();
    await run.getByLabel("replicas (optional)").fill("3");
    // another one has its own, and what was typed is kept
    await pick("Workflow", "Docs");
    await expect(run.getByRole("checkbox")).toHaveCount(0);
    await expect(go).toBeEnabled();
    await pick("Workflow", "Deploy");
    await expect(run.getByRole("combobox", { name: "target" })).toContainText("production");
    // what the other branch's does not take is to choose again there, and kept here
    await pick("Branch or tag", "preview");
    await expect(run.getByRole("combobox", { name: "target" })).toContainText("Choose…");
    await expect(go).toBeDisabled();
    await pick("Branch or tag", "main");
    await expect(run.getByRole("combobox", { name: "target" })).toContainText("production");
    const sent = page.waitForRequest((r) => r.method() === "POST" && r.url().endsWith("/pipelines"));
    await go.click();
    // not the default left as it was, which the server fills in
    expect((await sent).postDataJSON().variables).toEqual([
      { key: "target", value: "production" },
      { key: "dry-run", value: "false" },
      { key: "replicas", value: "3" },
      { key: "suffix", value: "" },
    ]);
    await at(page, new RegExp(`^${web}/-/pipelines/\\d+$`));
    const pipelines = await api("get", `/projects/${project.id}/pipelines`);
    expect(pipelines.map((p: { workflow: string }) => p.workflow), "it alone").toEqual(["Deploy"]);
    const { jobs } = await api("get", `/projects/${project.id}/pipelines/${pipelines[0].iid}`);
    expect(jobs.map((j: { name: string; status: string }) => [j.name, j.status])).toEqual([["go", "pending"]]);
  } finally {
    await remove();
  }
});

test("a runner is added in three steps: its settings, its command, then its machine connects", async ({ page }) => {
  await page.goto(`${P}/-/settings/ci_cd`);
  await expect(page.getByText("e2e fake runner")).toBeVisible();
  const window = page.getByRole("dialog", { name: "Add a runner" });
  const step = window.locator("[aria-current=step]");
  const name = window.getByPlaceholder("e.g. build-01");
  const command = window.locator("pre code");
  const token = async () => /fgrt-\S+/.exec(await command.innerText())![0];

  // gone on, come back, then given up: no runner is left
  const called = `ui-${Date.now() % 100000}`;
  const row = page.locator(".item", { hasText: called });
  await page.getByRole("button", { name: "Add a runner" }).click();
  await expect(window.getByRole("radio", { name: /^In containers/ })).toBeFocused();
  await name.fill(called);
  await window.getByRole("button", { name: "Next" }).click();
  await expect(row).toContainText("Waiting for its machine");
  await window.getByRole("button", { name: "Back" }).click();
  await window.getByRole("button", { name: "Cancel" }).click();
  await expect(window).toHaveCount(0);
  await expect(row).toHaveCount(0);

  // its settings, then the command with its token; a stray Esc does not lose it
  await page.getByRole("button", { name: "Add a runner" }).click();
  await name.fill(called);
  await window.getByPlaceholder("docker, linux").fill(called);
  await window.getByRole("checkbox", { name: "Run jobs without tags too" }).uncheck();
  await name.press("Enter");
  await expect(step).toContainText("The machine");
  await expect(command).toContainText("register --url");
  await expect(window).toContainText("Waiting for the machine…");
  await expect(window.getByRole("button", { name: "Next" })).toBeDisabled();
  await page.keyboard.press("Escape");
  const first = await token();

  // a setting changed on the way: the same runner, the same command
  await window.getByRole("button", { name: "Back" }).click();
  await expect(name).toHaveValue(called);
  await window.getByRole("checkbox", { name: "Protected branches and tags only" }).check();
  await window.getByRole("button", { name: "Next" }).click();
  await expect(command).toContainText(first);
  await expect(row).toHaveCount(1);
  await expect(row).toContainText("protected");

  // left there: its row says what it waits for, and gives a command again
  await window.getByRole("button", { name: "Finish later" }).click();
  await expect(window).toHaveCount(0);
  await row.getByRole("button", { name: "Show the command" }).click();
  await expect(step).toContainText("The machine");
  await expect(command).not.toContainText(first);

  // its machine comes: the window says it by itself, then the row
  const machine = await FakeForgustRunner.start(page.request, E2E_URL, await token());
  await expect(step).toContainText("Connected");
  await expect(window).toContainText("e2e is connected. It runs one job at a time.");
  await window.getByRole("button", { name: "Done" }).click();
  await expect(window).toHaveCount(0);
  await expect(row).toContainText("Online");
  machine.close();
  await row.getByRole("button", { name: /^Delete runner/ }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Delete runner" }).click();
  await expect(row).toHaveCount(0);
});

test("a runner whose jobs run on its machine itself: a tag, and one command that installs it", async ({ page }) => {
  const version = (await (await page.request.get("/api/v1/version")).json()).version as string;
  const window = page.getByRole("dialog", { name: "Add a runner" });
  const command = window.locator("pre code");
  const next = window.getByRole("button", { name: "Next" });
  const back = window.getByRole("button", { name: "Back" });
  const tag = `bench-${Date.now() % 100000}`;
  const row = page.locator(".item", { hasText: tag });

  // not for the whole instance, whose projects don't all trust each other
  await page.goto("/admin/runners");
  await page.getByRole("button", { name: "Add a runner" }).click();
  await expect(window.getByRole("radio", { name: /^On the machine itself/ })).toBeDisabled();
  await window.getByRole("button", { name: "Cancel" }).click();

  // its jobs ask for it by a tag: none, no going on
  await page.goto(`${P}/-/settings/ci_cd`);
  await page.getByRole("button", { name: "Add a runner" }).click();
  // the choice has the keyboard: an arrow changes it, Enter goes on
  await expect(window.getByRole("radio", { name: /^In containers/ })).toBeFocused();
  await page.keyboard.press("ArrowRight");
  await expect(window).toContainText("each can read the files and secrets of the others");
  await expect(window.getByRole("checkbox", { name: "Run jobs without tags too" })).toHaveCount(0);
  await page.keyboard.press("Enter");
  const tags = window.getByRole("textbox", { name: "Tags" });
  await expect(tags).toBeFocused();
  await tags.fill(tag);
  await expect(window).toContainText(`runs-on: [${tag}]`);
  await next.click();
  // the archive release.yml attaches, of the server's own release
  const install = `/releases/download/v${version}/forgust-runner-${version}-linux-$(uname -m).tar.gz`;
  await expect(command).toContainText(install);
  // unpacked apart: the runner puts itself in place once it may
  await expect(command).toContainText('| tar -xz -C "$d"');
  await expect(command).toContainText('sudo "$d/bin/forgust-runner" install');

  // in containers after all, and back: the command follows
  await back.click();
  await window.getByRole("radio", { name: /^In containers/ }).click();
  await next.click();
  await expect(command).toContainText("docker run");
  await back.click();
  await window.getByRole("radio", { name: /^On the machine itself/ }).click();
  await next.click();
  await expect(command).toContainText(install);

  // left there, its row gives that command again, then its machine comes
  await window.getByRole("button", { name: "Finish later" }).click();
  await expect(row).toContainText("without Docker");
  await row.getByRole("button", { name: "Show the command" }).click();
  await expect(command).toContainText(install);
  const machine = await FakeForgustRunner.start(page.request, E2E_URL, /fgrt-\S+/.exec(await command.innerText())![0]);
  await expect(window).toContainText(`It takes the jobs that have runs-on: [${tag}] and no image.`);
  await window.getByRole("button", { name: "Done" }).click();
  machine.close();

  // edited, it keeps its tag
  await row.getByRole("button", { name: /^Edit runner/ }).click();
  const edit = page.getByRole("dialog", { name: /^Edit runner/ });
  await expect(edit.getByRole("checkbox", { name: "Run jobs without tags too" })).toHaveCount(0);
  await edit.getByRole("checkbox", { name: "Protected branches and tags only" }).check();
  await edit.getByRole("button", { name: "Save" }).click();
  await expect(row).toContainText("protected");
  await expect(row).toContainText("without Docker");
  await row.getByRole("button", { name: /^Delete runner/ }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Delete runner" }).click();
  await expect(row).toHaveCount(0);
});

test("CI/CD settings: variables", async ({ page }) => {
  await page.goto(`${P}/-/settings/ci_cd`);
  const key = `E2E_${Date.now() % 100000}`;
  await page.getByRole("button", { name: "Add a variable" }).click();
  const variable = page.getByRole("dialog", { name: "Add a variable" });
  await variable.getByLabel("Key", { exact: true }).fill(key);
  await variable.getByLabel("Value", { exact: true }).fill("super-secret-value");
  await variable.getByRole("checkbox", { name: /Masked/ }).check();
  await variable.getByRole("button", { name: "Add variable" }).click();
  const item = page.locator(".item", { hasText: key });
  await expect(item).toContainText("masked");
  await expect(item).not.toContainText("super-secret-value");
  await item.getByRole("button", { name: `Delete ${key}` }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Delete variable" }).click();
  await expect(page.locator(".item", { hasText: key })).toHaveCount(0);
});

test("CI/CD settings: a variable that is a reference to the secret storage", async ({ page }) => {
  // the scratch server has no secret storage: the page is told it has, and what it saves is answered here
  await page.route("**/api/v1/session", async (route) => {
    const response = await route.fetch();
    await route.fulfill({ response, json: { ...(await response.json()), secret_storage: { variables: true, admin: false, projects: false } } });
  });
  const saved: Record<string, unknown>[] = [];
  await page.route("**/api/v1/projects/*/variables", async (route) => {
    if (route.request().method() === "POST") {
      saved.push(route.request().postDataJSON());
    }
    return route.fulfill({ json: saved });
  });
  await page.goto(`${P}/-/settings/ci_cd`);
  await page.getByRole("button", { name: "Add a variable" }).click();
  const variable = page.getByRole("dialog", { name: "Add a variable" });
  await variable.getByLabel("Key", { exact: true }).fill("DB_PASSWORD");
  await variable.getByRole("combobox", { name: "Source" }).click();
  await page.getByRole("option", { name: /^Secret storage/ }).click();
  // always masked: there is nothing to choose
  await expect(variable.getByRole("checkbox", { name: /Masked/ })).toBeChecked();
  await expect(variable.getByRole("checkbox", { name: /Masked/ })).toBeDisabled();
  await variable.getByLabel(/^Reference/).fill("secret/shop/db#password");
  await variable.getByRole("button", { name: "Add variable" }).click();
  const item = page.locator(".item", { hasText: "DB_PASSWORD" });
  await expect(item).toContainText("Secret storage");
  await expect(item).toContainText("secret/shop/db#password");
  expect(saved[0]).toMatchObject({ source: "reference", value: "secret/shop/db#password", masked: true });
});

test("commit list shows pipeline status", async ({ page }) => {
  // a project of its own: whatever the other tests ran on the shared one, its pipeline waits for a runner
  const { web, remove } = await freshProject(page, "commit-status", {
    ".forgust/workflows/ci.yml": "on: [push]\njobs:\n  build:\n    image: alpine\n    steps:\n      - run: echo hi\n",
    "src/a.txt": "a\n",
  });
  try {
    await page.goto(`${web}/-/commits/main`);
    await expect(page.locator(".flow-came").first().locator(".st")).toBeVisible();
    // a folder's history says each one's, however it went
    await page.goto(`${web}/-/commits/main/src`);
    await expect(page.locator(".commit-row").first().locator(".st")).toBeVisible();
  } finally {
    await remove();
  }
});

test("a schedule runs one workflow with its inputs, or all", async ({ page }) => {
  const nightly = `name: Nightly
on:
  manual:
    inputs:
      target: { type: choice, options: [staging, production], required: true }
      dry-run: { type: boolean, default: true }
defaults: { image: alpine }
jobs:
  go: { steps: [{ run: "nightly \${{ inputs.target }}" }] }
`;
  const docs = "name: Docs\non: manual\ndefaults: { image: alpine }\njobs:\n  docs: { steps: [{ run: make docs }] }\n";
  const { project, web, api, remove } = await freshProject(page, "schedule-inputs", {
    ".forgust/workflows/docs.yml": docs,
    ".forgust/workflows/nightly.yml": nightly,
  });
  const schedules = `/projects/${project.id}/pipeline_schedules`;
  try {
    // one from before: every workflow, a variable of its own
    await api("post", schedules, { description: "Old", ref: "main", cron: "0 3 * * *", variables: [{ key: "target", value: "staging" }, { key: "EXTRA", value: "1" }] });
    await page.goto(`${web}/-/pipeline_schedules`);
    const win = page.getByRole("dialog");
    const pick = async (field: string, option: string) => {
      await win.getByRole("combobox", { name: field }).click();
      await page.getByRole("option", { name: option, exact: true }).click();
    };
    const row = (name: string) => page.getByRole("article", { name: `Schedule ${name}` });
    const act = async (name: string, action: string) => {
      await row(name).getByRole("button", { name: `Actions for ${name}` }).click();
      await page.getByRole("menuitem", { name: action }).click();
    };
    const saved = async (name: string) => {
      await expect(win).toHaveCount(0);
      const list = (await api("get", schedules)) as { description: string; workflow?: string | null; active: boolean; variables: unknown[] }[];
      const s = list.find((x) => x.description === name)!;
      return { workflow: s.workflow, active: s.active, variables: s.variables };
    };
    await page.getByRole("button", { name: "Add a schedule" }).click();
    await win.getByPlaceholder("Nightly build").fill("New");
    await pick("Workflow", "Nightly");
    await expect(win.getByRole("button", { name: "Add schedule" })).toBeDisabled();
    await pick("target", "production");
    await win.getByRole("button", { name: "Add schedule" }).click();
    const file = ".forgust/workflows/nightly.yml";
    expect(await saved("New")).toEqual({ workflow: file, active: true, variables: [{ key: "target", value: "production" }] });
    await expect(row("New")).toContainText("runs nightly.yml");
    // paused, it keeps what it runs; edited, its inputs are its fields, not variables
    await act("New", "Pause");
    await expect(row("New")).toContainText("Paused");
    await act("New", "Edit");
    await expect(win.getByRole("combobox", { name: "target" })).toContainText("production");
    await expect(win.getByLabel("Variable name")).toHaveCount(0);
    await win.getByRole("checkbox", { name: "dry-run" }).uncheck();
    await win.getByRole("button", { name: "Save" }).click();
    expect(await saved("New")).toEqual({ workflow: file, active: false, variables: [{ key: "target", value: "production" }, { key: "dry-run", value: "false" }] });
    // the old one still runs them all, its variables as they were, until one is chosen
    await act("Old", "Edit");
    await expect(win.getByRole("combobox", { name: "Workflow" })).toContainText("All that run by hand");
    await expect(win.getByLabel("Variable name")).toHaveCount(2);
    // edited before its workflow is chosen, a variable is still its input
    await win.getByLabel("Variable value").first().fill("production");
    await pick("Workflow", "Nightly");
    await expect(win.getByRole("combobox", { name: "target" })).toContainText("production");
    await expect(win.getByLabel("Variable name")).toHaveCount(1);
    await pick("Workflow", "All that run by hand");
    await win.getByRole("button", { name: "Save" }).click();
    expect(await saved("Old")).toEqual({ workflow: null, active: true, variables: [{ key: "target", value: "production" }, { key: "EXTRA", value: "1" }] });
    // a value its workflow no longer takes is to choose again, even with a default
    const push = (message: string, action: object) => api("post", `/projects/${project.id}/repository/commits`, { branch: "main", commit_message: message, actions: [action] });
    await push("Other targets", { action: "update", file_path: file, content: nightly.replace("production], required: true", "preprod], default: preprod") });
    await act("New", "Edit");
    await expect(win.getByText("It was saved with “production”")).toBeVisible();
    await expect(win.getByRole("button", { name: "Save" })).toBeDisabled();
    await pick("target", "preprod");
    await expect(win.getByRole("button", { name: "Save" })).toBeEnabled();
    await win.getByRole("button", { name: "Cancel" }).click();
    await expect(win).toHaveCount(0);
    // its workflow gone: said, and no other in its place
    await push("No nightly", { action: "delete", file_path: file });
    await act("New", "Edit");
    await expect(win.getByText(`${file} does not run by hand on this branch`)).toBeVisible();
    // one workflow left: all of them can still be chosen, and it taken back
    await pick("Workflow", "Docs");
    await pick("Workflow", "All that run by hand");
    await win.getByRole("button", { name: "Cancel" }).click();
    await expect(win).toHaveCount(0);
    await act("New", "Edit");
    await expect(win.getByRole("combobox", { name: "Workflow" })).toContainText(file);
    await win.getByRole("button", { name: "Save" }).click();
    expect((await saved("New")).workflow).toBe(file);
  } finally {
    await remove();
  }
});

test("schedules", async ({ page }) => {
  test.skip(isMobile(page), "the form is the same on mobile");
  await page.goto(`${P}/-/pipeline_schedules`);
  await page.getByRole("button", { name: "Add a schedule" }).click();
  await page.getByPlaceholder("Nightly build").fill("Nightly e2e");
  // when, asked as a sentence: every weekday, at the 03:00 a new schedule starts with
  await page.getByRole("combobox", { name: "Repeat" }).click();
  await page.getByRole("option", { name: /^Every weekday/ }).click();
  await expect(page.getByText("Runs every weekday at 03:00")).toBeVisible();
  await page.getByRole("button", { name: "Add schedule" }).click();
  // a row, in words; its cron line in the sentence's title
  const row = page.getByRole("article", { name: "Schedule Nightly e2e" }).first();
  await expect(row).toContainText("Every weekday at 03:00");
  await expect(row.locator(".row-meta")).toHaveAttribute("title", /^cron: 0 3 \* \* 1-5\nruns as /);
  await row.getByRole("button", { name: "Actions for Nightly e2e" }).click();
  await page.getByRole("menuitem", { name: "Delete" }).click();
  await page.getByRole("alertdialog").getByRole("button", { name: "Delete schedule" }).click();
  await expect(page.getByRole("article", { name: "Schedule Nightly e2e" })).toHaveCount(0);
});

test("a job's log: a line has its address, following it stops as the reader goes up, and its attempts lead to each other", async ({ page }) => {
  const csrf = await csrfHeaders(page);
  const project = await (await page.request.get(`/api/v1/resolve?path=${P.slice(1)}`)).json();
  const api = `/api/v1/projects/${project.id}`;
  const tag = `e2e-log-${Date.now() % 100000}`;
  let fake: FakeForgustRunner | null = null;
  try {
    const ci = `on: push\njobs:\n  flaky:\n    image: alpine\n    runs-on: [${tag}]\n    allow-failure: true\n    steps:\n      - run: make\n`;
    const c = await page.request.post(`${api}/repository/commits`, {
      headers: csrf,
      data: { branch: tag, start_branch: "main", commit_message: "log", actions: [{ action: "update", file_path: ".forgust/workflows/ci.yml", content: ci }] },
    });
    expect(c.ok(), await c.text()).toBe(true);
    const runner = await (await page.request.post(`${api}/runners`, { headers: csrf, data: { description: tag, tags: [tag], run_untagged: false } })).json();
    fake = await FakeForgustRunner.start(page.request, E2E_URL, runner.token);
    const job = await fake.next();
    const lines = (from: number, to: number) => Array.from({ length: to - from + 1 }, (_, i) => `row ${from + i}.\n`).join("");
    // `tput sgr0` and a link: neither is text
    fake.log(job, `section_start:1:make[collapsed=true]\r\x1b[0Kmake\n\x1b[32mgreen\x1b(B\x1b[m \x1b]8;;https://example.com\x1b\\docs\x1b]8;;\x1b\\\r\r\n${lines(3, 100)}section_end:2:make\r\x1b[0K\n${lines(101, 200)}`);
    await page.goto(`${P}/-/jobs/${job.id}`);
    const row = (n: number) => page.locator(`.log-line[data-n="${n}"]`);

    // it follows the end; gone up, however it was, it stays there
    await expect(row(200)).toBeInViewport();
    await page.evaluate(() => window.scrollTo({ top: 200 }));
    const follow = page.getByRole("button", { name: "Follow" });
    await expect(follow).toHaveCount(1);
    fake.log(job, lines(201, 260));
    await expect(row(260)).toHaveCount(1);
    expect(await page.evaluate(() => window.scrollY)).toBe(200);
    await follow.click();
    await expect(row(260)).toBeInViewport();

    // a line's number is its address, in a section that was closed too
    await expect(row(50)).toHaveCount(0);
    await page.locator(".log-header", { hasText: "make" }).locator(".log-text").click();
    await expect(row(2).locator(".log-text")).toHaveText("green docs");
    await row(50).locator(".log-n").click();
    await expect(page).toHaveURL(/#L50$/);
    await expect(row(50)).toHaveClass(/chosen/);
    await page.reload();
    await expect(row(50)).toBeInViewport();
    await expect(row(50)).toHaveClass(/chosen/);
    await expect(row(50)).toContainText("row 50.");

    await fake.finish(job, "failed");
    await expect(page.locator(".job-state")).toContainText("allowed to fail");
    await page.locator(".job-pane-head").getByRole("button", { name: "Retry" }).click();
    await expect(page).not.toHaveURL(new RegExp(`/jobs/${job.id}\\b`));
    // on a phone, the facts open from their line, and stay open from an attempt to another
    if (isMobile(page)) await page.getByRole("button", { name: "Runner, image and times", expanded: false }).click();
    await page.getByRole("link", { name: "Attempt 1", exact: true }).click();
    await at(page, new RegExp(`^${P}/-/jobs/${job.id}$`));
    await expect(page.getByRole("link", { name: "Attempt 2", exact: true })).toBeVisible();
  } finally {
    fake?.close();
    await page.request.delete(`${api}/repository/branches/${tag}`, { headers: csrf });
  }
});
