import { test, expect, P, at, isMobile, freshProject } from "./fixtures";

// A project opens on its Overview: what it is and where it is; its files are Code's Files page.

test("a project opens on its Overview, and Code holds only its code", async ({ page }) => {
  await page.goto(P);
  const menu = page.locator(".sidebar");
  if (!isMobile(page)) await expect(menu.locator(".side-link.active")).toHaveText(/Overview/);
  // the README, and what the project holds
  await expect(page.locator("#readme")).toContainText("A fixture project");
  await expect(page.getByRole("complementary", { name: "About this project" })).toBeVisible();
  await expect(page.locator(".page-head").getByRole("button", { name: "Clone" })).toBeVisible();
  // whether it lives: the default branch's commits of the last 20 weeks and who wrote them, as
  // Analytics counts them (in the background, after a push)
  const activity = page.getByRole("region", { name: "Activity" });
  // a number and its word never part (a no-break space between them)
  await expect(activity).toContainText(/\d+\scommits? · \d+\s(person|people)/, { timeout: 20_000 });
  await expect(activity.getByRole("group", { name: /^Most commits: / })).toBeVisible();
  await expect(activity.getByRole("link", { name: "Analytics" })).toHaveAttribute("href", `${P}/-/analytics`);
  // what it looks like, at a glance: the root's folders and files, each into Files (read there)
  await expect(page.getByRole("region", { name: "Code" }).getByRole("link", { name: "src", exact: true })).toHaveAttribute("href", `${P}/-/tree/main/src`);
  await expect(page.locator(".tree-row")).toHaveCount(0);
  // on a phone the bar keeps to the sections
  if (isMobile(page)) await expect(page.locator(".bottom-bar")).not.toContainText("Overview");

  // Code: the files and the README, at an address of their own, without the project's head
  if (isMobile(page)) await page.getByLabel("Open navigation").click();
  await menu.getByRole("link", { name: "Code" }).click();
  await at(page, `${P}/-/tree/main`);
  // on a phone the drawer stays open on Code's pages: a page closes it
  if (isMobile(page)) {
    await menu.getByRole("link", { name: "Files" }).click();
    await expect(menu).not.toBeInViewport();
  }
  await expect(page.getByRole("link", { name: "src", exact: true }).first()).toBeVisible();
  // its README is the Overview's: not here again
  await expect(page.locator("#readme")).toHaveCount(0);
  await expect(page.locator(".page-head.repo-head")).toHaveCount(0);
  await expect(page.getByRole("complementary", { name: "About this project" })).toHaveCount(0);
  // a folder, and back to the Files page, not to the Overview: by the menu beside the tree, by
  // its path on a phone
  await page.getByRole("link", { name: "src", exact: true }).first().click();
  await at(page, `${P}/-/tree/main/src`);
  if (isMobile(page)) await page.locator(".files-bar .crumbs").getByRole("link", { name: P.split("/").pop(), exact: true }).click();
  else await page.locator(".sidebar").getByRole("link", { name: "Files", exact: true }).click();
  await at(page, `${P}/-/tree/main`);
});

test("For you: what waits on whoever can act on it, nothing for a guest or a reporter", async ({ page, browser }) => {
  test.skip(isMobile(page), "the same page; the desktop run covers it");
  const { project, web, api, git, commit, remove } = await freshProject(page, "overview", { "README.md": "# Overview\n\nWhat this project is.\n" });
  const username = `guest${Date.now() % 1_000_000}`;
  const pw = "a-long-test-password";
  const user = await api("post", "/admin/users", { username, email: `${username}@example.com`, password: pw });
  const guest = await browser.newContext({ storageState: { cookies: [], origins: [] } });
  try {
    // a tag without a release waits on those who release
    await api("post", `/projects/${project.id}/repository/tags`, { tag_name: "v0.1.0", ref: "main" });
    await page.goto(web);
    const forYou = page.getByRole("region", { name: "For you" });
    await expect(forYou).toContainText("v0.1.0 has no release");
    await expect(forYou.getByRole("link", { name: "Release v0.1.0" })).toHaveAttribute("href", `${web}/-/releases/new?tag=v0.1.0`);
    // put away until the next release: another tag does not bring it back; once that release is
    // out, the first tag after it does
    const dismiss = async (until: string) => {
      await forYou.getByRole("button", { name: "Dismiss" }).click();
      await page.getByRole("menuitem", { name: until }).click();
      await expect(forYou).toHaveCount(0);
    };
    await dismiss("Until the next release");
    await api("post", `/projects/${project.id}/repository/tags`, { tag_name: "v0.2.0", ref: "main" });
    await page.reload();
    await expect(page.locator("#readme")).toContainText("What this project is.");
    await expect(forYou).toHaveCount(0);
    await api("post", `/projects/${project.id}/releases`, { tag_name: "v0.2.0" });
    await new Promise((r) => setTimeout(r, 1100)); // a commit's date is in seconds: later than the release's
    commit("more", { "more.txt": "more\n" });
    git("tag", "v0.3.0");
    git("push", "-q", "origin", "main", "v0.3.0");
    await page.reload();
    await expect(forYou).toContainText("v0.3.0 has no release");
    // for good, unless its page is asked to show it again
    await dismiss("Never again in this project");
    await page.goto(`${web}/-/releases`);
    await page.getByRole("button", { name: "Show it again" }).click();
    await expect(page.getByRole("region", { name: "Not released yet" })).toContainText("v0.3.0 has no release");
    // a guest has nothing to do here; on a private project it does not read the code either
    const member = (level: string) => api("post", `/projects/${project.id}/members`, { username, access_level: level });
    await member("guest");
    const g = await guest.newPage();
    await g.goto("/login");
    await g.getByLabel("Username or email").fill(username);
    await g.getByLabel("Password").fill(pw);
    await g.getByRole("button", { name: "Sign in", exact: true }).click();
    await expect.poll(() => g.evaluate(() => location.pathname)).not.toBe("/login");
    await g.goto(web);
    await expect(g.locator(".page-head h1")).toBeVisible();
    await expect(g.getByText("You can see this project but not its code")).toBeVisible();
    // their menu holds what they may open: no Code, the releases
    await expect(g.locator(".sidebar").getByRole("link", { name: "Code", exact: true })).toHaveCount(0);
    await expect(g.locator(".sidebar").getByRole("link", { name: "Releases", exact: true })).toHaveCount(1);
    await expect(g.getByRole("region", { name: "For you" })).toHaveCount(0);
    await expect(g.getByRole("region", { name: "Code" })).toHaveCount(0);
    // a page their role does not show, opened by its address: one screen, which says the role it
    // needs, theirs, who can give it, and the way back
    await g.goto(`${web}/-/pipelines`);
    await expect(g.getByRole("heading", { name: "Your role does not show this page" })).toBeVisible();
    await expect(g.getByText("You are a Guest of")).toContainText("this page is for Reporters and above");
    await expect(g.getByText("can give you the Reporter role")).toBeVisible();
    await expect(g.locator(".lost-ways").getByRole("link")).toHaveText([/^Back to /, "Home"]);
    await expect(g.locator(".lost-ways").getByRole("link").first()).toHaveAttribute("href", web);
    await g.goto(web);
    // a reporter reads what the project is, and has nothing to do here either
    await api("delete", `/projects/${project.id}/members/${user.id}`);
    await member("reporter");
    await g.reload();
    await expect(g.locator("#readme")).toContainText("What this project is.");
    // and what it looks like: its files at a glance
    await expect(g.getByRole("region", { name: "Code" }).getByRole("link", { name: "README.md", exact: true })).toBeVisible();
    await expect(g.getByRole("region", { name: "For you" })).toHaveCount(0);
  } finally {
    await guest.close();
    await api("delete", `/admin/users/${user.id}`);
    await remove();
  }
});

test("the code at a glance: ten entries at most, then how many more Files holds", async ({ page }) => {
  test.skip(isMobile(page), "the same list; the desktop run covers it");
  // the README and 13 files: 14 entries at the root
  const files = Object.fromEntries(Array.from({ length: 13 }, (_, i) => [`file${String(i + 1).padStart(2, "0")}.txt`, `${i + 1}\n`]));
  const { web, remove } = await freshProject(page, "glance", { "README.md": "# Glance\n", ...files });
  try {
    await page.goto(web);
    const code = page.getByRole("region", { name: "Code" });
    await expect(code.getByRole("listitem")).toHaveCount(11);
    await expect(code.getByRole("link", { name: "file10.txt", exact: true })).toBeVisible();
    await expect(code.getByRole("link", { name: "file11.txt", exact: true })).toHaveCount(0);
    await expect(code.getByRole("link", { name: "+4 more" })).toHaveAttribute("href", `${web}/-/tree/main`);
  } finally {
    await remove();
  }
});

test("Status: production once a deployment ran there, never for one that waits", async ({ page }) => {
  test.skip(isMobile(page), "the same card; the desktop run covers it");
  // a deploy job on main: no runner here, so its deployment waits, made with the pipeline
  const ci = "on: push\njobs:\n  deploy:\n    image: alpine\n    steps:\n      - run: deploy\n    environment:\n      name: production\n      url: https://shop.example.com\n";
  const { project, web, api, remove } = await freshProject(page, "production", { "README.md": "# Production\n", ".forgust/workflows/deploy.yml": ci });
  try {
    type Env = { tier: string; last_deployment?: { status: string } | null };
    await expect
      .poll(async () => ((await api("get", `/projects/${project.id}/environments`)) as Env[]).map((e) => `${e.tier} ${e.last_deployment?.status}`), {
        timeout: 20_000,
      })
      .toEqual(["production created"]);
    await page.goto(web);
    const where = page.getByRole("region", { name: "Status", exact: true });
    await expect(where).toContainText(/Pipeline #\d+/);
    // nothing runs there yet: no row, not one saying a deployment waits
    await expect(where.getByRole("link", { name: "production" })).toHaveCount(0);
    await expect(where).not.toContainText("Deploy");
  } finally {
    await remove();
  }
});

test("a star: its count on the Overview, the project first in the switcher and on Projects", async ({ page, browser }) => {
  // a person of its own: their switcher and their Projects page show nobody else's stars
  const { project, web, api, remove } = await freshProject(page, "stars", { "README.md": "# Stars\n" });
  const group = await api("get", `/resolve?path=${project.full_path.split("/")[0]}`);
  const other = await api("post", "/projects", { namespace_id: group.id, name: `Other ${project.id}`, path: `other-${project.id}` });
  const username = `star${project.id}`;
  const pw = "a-long-test-password";
  const user = await api("post", "/admin/users", { username, email: `${username}@example.com`, password: pw });
  const ctx = await browser.newContext({ storageState: { cookies: [], origins: [] } });
  try {
    for (const p of [project, other]) await api("post", `/projects/${p.id}/members`, { username, access_level: "developer" });
    const s = await ctx.newPage();
    await s.goto("/login");
    await s.getByLabel("Username or email").fill(username);
    await s.getByLabel("Password").fill(pw);
    await s.getByRole("button", { name: "Sign in", exact: true }).click();
    await expect.poll(() => s.evaluate(() => location.pathname)).not.toBe("/login");

    // none yet: the word alone; once given, filled, with its count
    await s.goto(web);
    const head = s.locator(".page-head");
    await expect(head.getByRole("button", { name: "Star", exact: true })).toHaveAttribute("aria-pressed", "false");
    await head.getByRole("button", { name: "Star", exact: true }).click();
    await expect(head.getByRole("button", { name: "Starred 1" })).toHaveAttribute("aria-pressed", "true");
    // someone else sees the count, not the star as theirs
    await page.goto(web);
    await expect(page.locator(".page-head").getByRole("button", { name: "Star 1" })).toHaveAttribute("aria-pressed", "false");

    // from another project, the switcher lists it under Starred, and not again under Recent projects
    await s.goto(`/${other.full_path}`);
    await s.locator(".top-context").click();
    const starred = s.getByRole("group", { name: "Starred" });
    await expect(starred.getByRole("menuitem", { name: project.name })).toBeVisible();
    await expect(s.getByRole("group", { name: "Recent projects" }).getByRole("menuitem", { name: project.name })).toHaveCount(0);
    await s.keyboard.press("Escape");

    // the Projects page: first, in a section of its own, once
    await s.goto("/dashboard/projects");
    const section = s.getByRole("region", { name: "Starred" });
    await expect(section.locator(".project-row")).toHaveCount(1);
    await expect(section.locator(".project-row")).toContainText(project.full_path);
    await expect(s.locator(".project-row", { hasText: `/${project.path}` })).toHaveCount(1);
    await expect(s.getByRole("heading", { name: "Other projects" })).toBeVisible();

    // taken back: the word alone again, and the section goes
    await s.goto(web);
    await head.getByRole("button", { name: "Starred 1" }).click();
    await expect(head.getByRole("button", { name: "Star", exact: true })).toHaveAttribute("aria-pressed", "false");
    await s.goto("/dashboard/projects");
    await expect(s.locator(".project-row", { hasText: `/${project.path}` })).toHaveCount(1);
    await expect(s.getByRole("region", { name: "Starred" })).toHaveCount(0);
  } finally {
    await ctx.close();
    // the person's stars go with them
    await api("delete", `/admin/users/${user.id}`);
    await api("delete", `/projects/${other.id}`);
    await remove();
  }
});

// How to install it: what the registries say is stood in for (the test server asks nobody).
test("Install: each command its registry verifies, with Copy; a Maintainer hides one", async ({ page }) => {
  const { project, web, remove } = await freshProject(page, "install", { "README.md": "# Tool\n" }, { visibility: "public" });
  const tool = {
    ecosystem: "cargo",
    name: "tool",
    usage: "command",
    command: "cargo install tool",
    registry: "crates.io",
    url: "https://crates.io/crates/tool",
    version: "1.2.0",
    verified: true,
    addresses: [],
    via: "project",
    address: null,
    read: true,
  };
  const widget = {
    ecosystem: "npm",
    name: "@acme/widget",
    usage: "library",
    command: "npm install @acme/widget",
    registry: "npm",
    url: "https://www.npmjs.com/package/@acme/widget",
    version: "2.0.0",
    verified: true,
    addresses: [],
    via: "import",
    address: "github.com/acme/widget",
    read: true,
  };
  let hidden: string[] = [];
  const card = () => ({ lines: [tool, widget].filter((l) => !hidden.includes(l.name)), hidden: [tool, widget].filter((l) => hidden.includes(l.name)), unconfirmed: [], editable: true });
  await page.route(`**/api/v1/projects/${project.id}/install`, (route) => route.fulfill({ json: card() }));
  await page.route(`**/api/v1/projects/${project.id}/install/hidden`, (route) => {
    const body = route.request().postDataJSON();
    hidden = body.hidden ? [...hidden, body.name] : hidden.filter((n) => n !== body.name);
    return route.fulfill({ json: card() });
  });
  await page.goto(web);
  const install = page.getByRole("region", { name: "Install" });
  await expect(install.locator("code")).toHaveText(["cargo install tool", "npm install @acme/widget"]);
  // its registry's page, the version an install gets; what verified it, where it was imported from when it says so
  await expect(install.getByRole("link", { name: "crates.io · 1.2.0" })).toHaveAttribute("href", "https://crates.io/crates/tool");
  await expect(install.locator(".install-verified")).toHaveCount(2);
  await expect(install.locator(".install-verified").first()).toContainText("verified");
  await expect(install.locator(".install-verified").first()).toHaveAttribute("title", "Verified: crates.io names this project as the package's source");
  await expect(install.locator(".install-verified").last()).toHaveAttribute("title", "Verified: npm names github.com/acme/widget, where this project was imported from");
  // first of the side cards; on a phone, after For you and before Status
  if (!isMobile(page)) await expect(page.locator(".overview-side > section").first()).toHaveClass(/install-card/);
  await page.context().grantPermissions(["clipboard-read", "clipboard-write"]);
  await install.getByRole("button", { name: "Copy cargo install tool" }).click();
  await expect(install.locator(".copy-swap[data-copied=copied]")).toHaveCount(1);
  // a Maintainer hides one from visitors: still listed for them, under the others; and back
  await install.getByRole("button", { name: "Hide npm install @acme/widget from visitors" }).click();
  await expect(install.locator("li").last()).toHaveClass("install-hidden");
  await expect(install.getByRole("button", { name: "Show npm install @acme/widget to visitors" })).toBeVisible();
  await install.getByRole("button", { name: "Show npm install @acme/widget to visitors" }).click();
  await expect(install.locator(".install-hidden")).toHaveCount(0);
  await remove();
});

// What its Maintainers are told: a command its registry does not verify, hidden until they show it
// ("not verified" and why in its tip); one never shown, with why; a read cut short.
test("Install: a command not verified, shown on the maintainers' word; one never shown", async ({ page }) => {
  const { project, web, remove } = await freshProject(page, "install-why", { "README.md": "# Tools\n" }, { visibility: "public" });
  const tools = {
    ecosystem: "pypi",
    name: "tools",
    usage: "library",
    command: "uv add tools",
    registry: "PyPI",
    url: "https://pypi.org/project/tools/",
    version: "0.3",
    verified: false,
    reason: "no_address",
    addresses: [],
    via: null,
    address: null,
    added: false,
    read: true,
  };
  const legacy = {
    ecosystem: "npm",
    name: "tools-legacy",
    usage: "library",
    command: "npm install tools-legacy",
    registry: "npm",
    url: "https://www.npmjs.com/package/tools-legacy",
    reason: "deprecated",
    message: "use tools",
    addresses: [],
    added: false,
    read: true,
  };
  let shown = false;
  const card = () => ({
    lines: shown ? [tools] : [],
    hidden: shown ? [] : [tools],
    unconfirmed: [legacy],
    incomplete: "a file too large",
    editable: true,
  });
  await page.route(`**/api/v1/projects/${project.id}/install`, (route) => route.fulfill({ json: card() }));
  await page.route(`**/api/v1/projects/${project.id}/install/hidden`, (route) => {
    shown = !route.request().postDataJSON().hidden;
    return route.fulfill({ json: card() });
  });
  await page.goto(web);
  const install = page.getByRole("region", { name: "Install" });
  // hidden from visitors until shown: dashed, not verified, why and where to write the address in its tip
  const row = install.locator("li").filter({ hasText: "uv add tools" });
  await expect(row).toHaveClass("install-hidden");
  await expect(row.locator(".install-unverified")).toContainText("not verified");
  await expect(row.locator(".install-unverified")).toHaveAttribute(
    "title",
    "Not verified: PyPI names no address for it. Add this project's address to the [project.urls] in its pyproject.toml.",
  );
  // never shown: why, and nothing to do
  await expect(install.locator(".install-unconfirmed code")).toHaveText("npm install tools-legacy");
  await expect(install.locator(".install-unconfirmed .install-source > span")).toHaveText('Not shown: deprecated on npm ("use tools")');
  await expect(install.locator(".install-unconfirmed").getByRole("button")).toHaveCount(0);
  await expect(install.locator(".install-note")).toHaveText("A file the card reads is over 4 MiB, so nothing was read: commands may be missing.");
  // shown on their word, then hidden again
  await install.getByRole("button", { name: "Show uv add tools to visitors" }).click();
  await expect(row).not.toHaveClass("install-hidden");
  await expect(row.locator(".install-unverified")).toHaveAttribute(
    "title",
    "Not verified: PyPI names no address for it. Shown on the word of the project's maintainers. Add this project's address to the [project.urls] in its pyproject.toml.",
  );
  await install.getByRole("button", { name: "Hide uv add tools from visitors" }).click();
  await expect(row).toHaveClass("install-hidden");
  await remove();
});

// A Maintainer adds a package its README does not name: shown at once, not verified until its registry
// answers; and takes it back.
test("Install: a package added by hand", async ({ page }) => {
  const { project, web, remove } = await freshProject(page, "install-add", { "README.md": "# Tools\n" }, { visibility: "public" });
  let lines: unknown[] = [];
  const card = () => ({ lines, hidden: [], unconfirmed: [], editable: true });
  await page.route(`**/api/v1/projects/${project.id}/install`, (route) => route.fulfill({ json: card() }));
  await page.route(`**/api/v1/projects/${project.id}/install/added`, (route) => {
    const body = route.request().postDataJSON();
    lines = body.added
      ? [
          {
            ecosystem: body.ecosystem,
            name: body.name,
            usage: body.usage,
            command: `cargo add ${body.name}`,
            registry: "crates.io",
            url: `https://crates.io/crates/${body.name}`,
            version: null,
            verified: false,
            reason: "pending",
            addresses: [],
            via: null,
            address: null,
            added: true,
            read: false,
          },
        ]
      : [];
    return route.fulfill({ json: card() });
  });
  await page.goto(web);
  const install = page.getByRole("region", { name: "Install" });
  await expect(install.locator(".install-note")).toHaveText("No package found in the default branch's manifests and README.");
  await install.getByRole("button", { name: "Add a package" }).click();
  const dialog = page.getByRole("dialog", { name: "Add a package" });
  await dialog.getByLabel("Package name").fill("tool-util");
  // what it is, as its registry's tool installs it
  await expect(dialog.getByRole("combobox", { name: "Installed with" })).toContainText("cargo add: a library, added to a project");
  await dialog.getByRole("button", { name: "Add package" }).click();
  await expect(dialog).toBeHidden();
  await expect(install.locator("code")).toHaveText("cargo add tool-util");
  await expect(install.locator(".install-source > span")).toContainText("added by hand");
  await expect(install.locator(".install-unverified")).toHaveAttribute(
    "title",
    "Not verified: waiting for crates.io's answer. Shown on the word of the project's maintainers.",
  );
  await install.getByRole("button", { name: "Remove cargo add tool-util from the card" }).click();
  // whatever leaves a list asks first
  await expect(page.getByRole("alertdialog")).toContainText("Remove the package tool-util?");
  await page.getByRole("alertdialog").getByRole("button", { name: "Remove package", exact: true }).click();
  await expect(install.locator("code")).toHaveCount(0);
  await remove();
});

// A long card: the address each command names in its tip; three commands, the others on asking, a
// Maintainer's hidden ones last.
test("Install: the address in a tip, a long card folds", async ({ page }) => {
  const { project, web, remove } = await freshProject(page, "install-long", { "README.md": "# Tools\n" }, { visibility: "public" });
  const line = (n: string) => ({
    ecosystem: "npm",
    name: `@acme/${n}`,
    usage: "library",
    command: `npm install @acme/${n}`,
    registry: "npm",
    url: `https://www.npmjs.com/package/@acme/${n}`,
    version: "1.0.0",
    verified: true,
    addresses: [],
    via: "mirror",
    address: "github.com/acme/tools",
    read: true,
  });
  await page.route(`**/api/v1/projects/${project.id}/install`, (route) => route.fulfill({ json: { lines: ["a", "b", "c", "d", "e"].map(line), hidden: [line("f")], unconfirmed: [], editable: true } }));
  await page.goto(web);
  const install = page.getByRole("region", { name: "Install" });
  await expect(install.locator("code")).toHaveText(["npm install @acme/a", "npm install @acme/b", "npm install @acme/c"]);
  await expect(install.locator(".install-source a").first()).toHaveText("npm · 1.0.0");
  await expect(install.locator(".install-mark").first()).toHaveAttribute("title", "Verified: npm names github.com/acme/tools, which this project mirrors");
  const more = install.getByRole("button", { name: "Show 3 more commands" });
  await expect(more).toHaveAttribute("aria-expanded", "false");
  await more.click();
  await expect(install.locator("code")).toHaveCount(6);
  await expect(install.locator("li").last()).toHaveClass("install-hidden");
  await expect(install.getByRole("button", { name: "Show npm install @acme/f to visitors" })).toBeVisible();
  await install.getByRole("button", { name: "Show less" }).click();
  await expect(install.locator("code")).toHaveCount(3);
  await remove();
});
