import type { Locator } from "@playwright/test";
import { test, expect, P, ADMIN, SEED, apiCall, avatarList, at, isMobile, freshProject } from "./fixtures";

test("dashboard → project through the sidebar and breadcrumbs", async ({ page }) => {
  test.skip(isMobile(page), "a phone has a bar in its place (phone.spec.ts)");
  await page.goto("/dashboard/projects");
  await expect(page.getByRole("heading", { name: "Projects", exact: true })).toBeVisible();
  const menu = page.locator(".sidebar");
  await expect(menu.getByRole("link", { name: "Projects" })).toHaveClass(/active/);
  await page.locator(".page").getByRole("link", { name: "e2e/shop" }).click();
  await at(page, P);
  await expect(page.locator(".page-head h1")).toBeVisible();
  // the project's sections replace the main menu; Code's own pages are Code's menu, one level deeper
  await expect(menu.getByRole("link", { name: "Merge requests" })).toBeVisible();
  await expect(menu.getByRole("link", { name: "Branches" })).toHaveCount(0);
  // Back comes first, then the sections: no section's heading in the project's menu
  await expect(menu.locator(".side-link.back")).toBeVisible();
  await expect(menu.getByRole("group", { name: "Code" })).toHaveCount(0);
  // what is looked at now and then, at the bottom of its menu
  await expect(menu.locator(".side-bottom .side-link")).toHaveText(["Analytics", "Members", "Settings"]);
  await menu.getByRole("link", { name: "Code" }).click();
  await expect(menu.locator(".side-link.back")).toHaveText("Overview");
  // its pages under its name
  await expect(menu.getByRole("group", { name: "Code" })).toBeVisible();
  // the bottom stays: a click away from any page of the project
  await expect(menu.locator(".side-bottom .side-link")).toHaveText(["Analytics", "Members", "Settings"]);
  await expect(menu.getByRole("link", { name: "Merge requests" })).toHaveCount(0);
  await menu.getByRole("link", { name: "Branches" }).click();
  await at(page, `${P}/-/branches`);
  await expect(menu.locator(".side-link.active")).toContainText("Branches");
  // the menu names the page: no crumb says it again
  await expect(page.locator(".breadcrumbs .current")).toHaveCount(0);
  // back to the project: its Overview, and the project's menu
  await menu.locator(".side-link.back").click();
  await at(page, P);
  await expect(menu.getByRole("link", { name: "Merge requests" })).toBeVisible();
  await expect(menu.locator(".side-link.active")).toContainText("Overview");
  await expect(menu.getByRole("group", { name: "Code" })).toHaveCount(0);
  // Settings, from the bottom: its pages, and back to the Overview
  await menu.locator(".side-bottom").getByRole("link", { name: "Settings" }).click();
  await at(page, `${P}/-/settings`);
  await expect(menu.getByRole("group", { name: "Settings" })).toBeVisible();
  // its own pages are the menu: the bottom keeps the others
  await expect(menu.locator(".side-bottom .side-link")).toHaveText(["Analytics", "Members"]);
  await menu.locator(".side-link.back").click();
  await at(page, P);
});

test("theme switch cycles and persists", async ({ page }) => {
  await page.goto("/");
  const btn = page.getByRole("button", { name: /^Theme:/ });
  const theme = () => page.evaluate(() => document.documentElement.dataset.theme ?? "system");
  if (isMobile(page)) {
    // on a phone the top bar leaves its room to the project's name: the theme is a line of the
    // avatar's menu, which opens its three choices
    await expect(btn).toBeHidden();
    const choose = async (name: string) => {
      await (await avatarList(page, /^Theme/)).getByRole("menuitemradio", { name, exact: true }).click();
      await expect(page.getByRole("menu")).toHaveCount(0);
      await page.locator(".avatar-btn").click();
      await expect(page.getByRole("menuitem", { name: /^Theme/ })).toContainText(name);
      await page.keyboard.press("Escape");
      await expect(page.getByRole("menu")).toHaveCount(0);
    };
    await choose("Dark");
    await expect.poll(theme).toBe("dark");
    await page.reload();
    expect(await theme()).toBe("dark");
    // back to system so other tests see the default
    await choose("System");
    await expect.poll(theme).toBe("system");
    return;
  }
  const start = await theme();
  await btn.click();
  // the new theme lands with the page's crossfade, a frame after the click
  await expect.poll(theme).not.toBe(start);
  const next = await theme();
  await page.reload();
  expect(await theme()).toBe(next);
  // back to system so other tests see the default
  while ((await theme()) !== "system") {
    const was = await theme();
    await page.getByRole("button", { name: /^Theme:/ }).click();
    await expect.poll(theme).not.toBe(was);
  }
});

test("sidebar collapse is remembered", async ({ page }) => {
  test.skip(isMobile(page), "no sidebar on small screens");
  await page.goto("/");
  await page.getByRole("button", { name: "Collapse sidebar" }).click();
  await expect(page.locator(".sidebar")).toHaveClass(/collapsed/);
  await page.reload();
  await expect(page.locator(".sidebar")).toHaveClass(/collapsed/);
  await page.getByRole("button", { name: "Expand sidebar" }).click();
  await expect(page.locator(".sidebar")).not.toHaveClass(/collapsed/);
});

test("command palette jumps to projects and files", async ({ page }) => {
  await page.goto("/dashboard/projects");
  await expect(page.getByRole("heading", { name: "Projects", exact: true })).toBeVisible();
  await page.keyboard.press("Control+k");
  const palette = page.getByRole("dialog", { name: "Search" });
  await palette.locator("input").fill("e2e/shop");
  // your projects may still be on their way: Enter opens the selected row
  await expect(palette.getByRole("option", { selected: true })).toContainText("e2e/shop");
  await expect(palette.getByRole("group", { name: "Projects" })).toBeVisible();
  await page.keyboard.press("Enter");
  await at(page, P);
  await expect(page.locator(".page-head h1")).toBeVisible();
  // `t`: file finder in the current project
  await page.keyboard.press("t");
  const dialog = page.getByRole("dialog", { name: "Search" });
  // less is found as the name is typed: the window keeps its height, its foot stays where it is
  const height = async () => (await dialog.boundingBox())!.height;
  const before = await height();
  await dialog.locator("input").fill("no such file");
  await expect(dialog.getByRole("option", { name: /\.rs$/ })).toHaveCount(0);
  expect(await height()).toBeGreaterThanOrEqual(before);
  await dialog.locator("input").fill("cart");
  await expect(dialog.getByRole("option").first()).toContainText("src/cart.rs");
  await page.keyboard.press("Enter");
  await at(page, `${P}/-/blob/main/src/cart.rs`);
  await expect(page.locator(".code-line").first()).toBeVisible();
  // `?`: help, closed by `?` again or by Escape
  const help = page.getByRole("dialog", { name: "Keyboard shortcuts" });
  await page.keyboard.press("?");
  await expect(help).toBeVisible();
  await page.keyboard.press("?");
  await expect(help).toBeHidden();
  await page.keyboard.press("?");
  await expect(help).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(help).toBeHidden();
});

test("the palette finds a project by what is typed, by its letters when nothing has that; Enter waits for the list", async ({ page }) => {
  // the list of your projects takes its time
  let come = () => {};
  const answer = new Promise<void>((r) => (come = r));
  await page.route(/\/api\/v1\/user\/projects\?/, async (route) => {
    await answer;
    await route.continue();
  });
  await page.goto("/profile");
  await expect(page.getByRole("heading", { level: 1 }).first()).toBeVisible();
  await page.keyboard.press("Control+k");
  const dialog = page.getByRole("dialog", { name: "Search" });
  await dialog.locator("input").fill("e2e/shop");
  await page.keyboard.press("Enter");
  await expect(dialog).toBeVisible();
  come();
  await at(page, P);
  await expect(page.locator(".page-head h1")).toBeVisible();
  await page.keyboard.press("Control+k");
  const chosen = dialog.getByRole("option", { selected: true });
  await dialog.locator("input").fill("e2shp");
  await expect(chosen).toContainText("e2e/shop");
  // once something has it as it is typed, only what does
  const projects = dialog.getByRole("group", { name: "Projects" }).getByRole("option");
  await dialog.locator("input").fill("shop");
  await expect(projects.first()).toContainText("e2e/shop");
  for (const name of await projects.allInnerTexts()) expect(name.toLowerCase()).toContain("shop");
});

test("pages and numbers in the palette", async ({ page }) => {
  await page.goto(P);
  await expect(page.locator(".page-head h1")).toBeVisible();
  // a page of the project by its name, or by another one
  await page.keyboard.press("Control+k");
  const dialog = page.getByRole("dialog", { name: "Search" });
  // what Enter opens: the first of what is found, after where to search
  const chosen = dialog.getByRole("option", { selected: true });
  await dialog.locator("input").fill("pipe");
  await expect(chosen).toHaveText("Pipelines");
  await dialog.locator("input").fill("mr");
  await expect(chosen).toHaveText("Merge requests");
  await page.keyboard.press("Enter");
  await at(page, `${P}/-/merge_requests`);
  // a page of your settings
  await page.keyboard.press("Control+k");
  await dialog.locator("input").fill("ssh");
  await expect(dialog.getByRole("group", { name: "Pages" }).getByRole("option").first()).toContainText("Your settings › SSH keys");
  await page.keyboard.press("Enter");
  await at(page, "/profile/keys");
  // a section of the project's settings, scrolled to
  await page.goto(P);
  await expect(page.locator(".page-head h1")).toBeVisible();
  await page.keyboard.press("Control+k");
  await dialog.locator("input").fill("deploy key");
  await expect(chosen).toHaveText("Settings › Machine access");
  await page.keyboard.press("Enter");
  await at(page, `${P}/-/settings/machine_access`);
  await expect(page.locator("#machine-access")).toBeInViewport();
  // a merge request by its number, from elsewhere: its title once found
  await page.keyboard.press("Control+k");
  await dialog.locator("input").fill(`${SEED.group}/${SEED.project}!1`);
  await expect(dialog.getByRole("group", { name: "Go to" }).getByRole("option")).toContainText("Checkout with discounts");
  await page.keyboard.press("Enter");
  await at(page, `${P}/-/merge_requests/1`);
});

test("the user menu works from the keyboard", async ({ page }) => {
  await page.goto("/");
  await page.locator(".avatar-btn").focus();
  await page.keyboard.press("Enter");
  const menu = page.getByRole("menu");
  await expect(menu).toBeVisible();
  await expect(menu.getByRole("menuitem", { name: "Your profile" })).toHaveAttribute("data-highlighted");
  await page.keyboard.press("ArrowDown");
  await expect(menu.getByRole("menuitem", { name: "Settings" })).toHaveAttribute("data-highlighted");
  await page.keyboard.press("Escape");
  await expect(menu).toBeHidden();
  await expect(page.locator(".avatar-btn")).toBeFocused();
});

test("a page opens at its top, even one already loaded; Back finds the list where it was", async ({ page }) => {
  const { project, web, api, remove } = await freshProject(page, "place", { "README.md": "# Place\n" });
  try {
    for (let i = 1; i <= 20; i++) await api("post", `/projects/${project.id}/issues`, { title: `Issue number ${i}`, description: "Some words.\n\n".repeat(30) });
    await page.goto(`${web}/-/issues`);
    const y = () => page.evaluate(() => Math.round(window.scrollY));
    // the first one made is the last of the list
    const issue = page.locator(".issue-row").getByRole("link", { name: "Issue number 1", exact: true });
    // read once: its data is here, its page takes the list's place in a single frame
    await issue.click();
    await expect(page.locator(".mr-title")).toBeVisible();
    await page.goBack();
    await issue.scrollIntoViewIfNeeded();
    await page.evaluate(() => window.scrollTo(0, document.body.scrollHeight));
    const left = await y();
    expect(left).toBeGreaterThan(100);
    await issue.click();
    await expect(page.locator(".mr-title")).toBeVisible();
    expect(await y()).toBe(0);
    await page.goBack();
    await expect(issue).toBeVisible();
    await expect.poll(y).toBe(left);
  } finally {
    await remove();
  }
});

test("tree keyboard navigation and hover prefetch", async ({ page }) => {
  await page.goto(`${P}/-/tree/main`);
  const requests: string[] = [];
  page.on("request", (r) => requests.push(r.url()));
  if (!isMobile(page)) {
    // the tree on the left: a name a pointer rests on comes ahead; j and k walk it, Enter opens
    const tree = page.locator("nav.file-tree");
    await expect(tree.getByRole("treeitem").first()).toBeVisible();
    await tree.getByRole("link", { name: "src", exact: true }).hover();
    await expect.poll(() => requests.some((u) => u.includes("/repository/tree") && u.includes("path=src"))).toBe(true);
    await page.mouse.move(0, 0);
    const names = await tree.getByRole("treeitem").evaluateAll((els) => els.map((e) => e.getAttribute("aria-label")));
    for (let i = 0; i <= names.indexOf("src"); i++) await page.keyboard.press("j");
    await expect(tree.getByRole("treeitem", { name: "src", exact: true })).toBeFocused();
    await page.keyboard.press("Enter");
    await at(page, `${P}/-/tree/main/src`);
    return;
  }
  // on a phone the tree is the folder's page
  await expect(page.locator(".tree-row").first()).toBeVisible();
  await page.locator(".tree-row a.tree-name", { hasText: "src" }).hover();
  await expect.poll(() => requests.some((u) => u.includes("/repository/tree") && u.includes("path=src"))).toBe(true);
  await page.mouse.move(0, 0);
  await page.locator("body").click({ position: { x: 5, y: 300 } }).catch(() => {});
  await page.keyboard.press("j");
  await expect(page.locator(".tree-row.selected")).toHaveCount(1);
  // walk to "src" and open it
  const names = await page.locator(".tree-row[data-row] .tree-name").allTextContents();
  const idx = names.indexOf("src");
  for (let i = 0; i < idx; i++) await page.keyboard.press("j");
  await page.keyboard.press("Enter");
  await at(page, `${P}/-/tree/main/src`);
});

test("line ranges with shift-click", async ({ page }) => {
  await page.goto(`${P}/-/blob/main/long.txt#L10`);
  await expect(page.locator("#L10")).toHaveClass(/target/);
  await page.locator("#L14 .ln a").click({ modifiers: ["Shift"] });
  await at(page, `${P}/-/blob/main/long.txt#L10-14`);
  await expect(page.locator(".code-line.target")).toHaveCount(5);
  await page.reload();
  await expect(page.locator(".code-line.target")).toHaveCount(5);
});

test("a branch you push offers its merge request, on one line", async ({ page }) => {
  const api = await apiCall(page);
  const { id } = await api("get", `/resolve?path=${P.slice(1)}`);
  const branch = `fix/pushed-${Date.now()}`;
  const push = (file_path: string, start_branch?: string) =>
    api("post", `/projects/${id}/repository/commits`, { branch, start_branch, commit_message: `Add ${file_path}`, actions: [{ action: "create", file_path, content: "x\n" }] });
  await page.goto(`${P}/-/merge_requests`);
  await expect(page.locator(".mr-row").first()).toBeVisible();
  // it comes by itself, on the page that was open
  await push("pushed.txt", "main");
  const line = page.getByRole("note").filter({ hasText: branch });
  await expect(line).toContainText(`You pushed ${branch} just now`);

  // dismissed, it is back with the next push only
  await line.getByRole("button", { name: "Dismiss" }).click();
  await expect(line).toHaveCount(0);
  await page.goto(P);
  // the project's title: its README has one of the same name
  await expect(page.locator(".repo-head h1")).toHaveText("Shop");
  await expect(line).toHaveCount(0);
  await push("pushed-again.txt");
  await expect(line).toBeVisible();
  await line.getByRole("link", { name: "Create merge request" }).click();
  await at(page, `${P}/-/merge_requests/new`);
  await expect(page.getByLabel(/^Source branch/)).toHaveText(branch);
  await api("delete", `/projects/${id}/repository/branches/${branch}`);
});

test("moving to another project forgets the previous project's branch", async ({ page }) => {
  await page.goto(`${P}/-/blob/${"feature/checkout"}/src/checkout.rs`);
  await expect(page.locator(".code-line").first()).toBeVisible();
  // a file opened from its address: the menu is Code's pages, on the file's branch (on a phone, the bar's Code)
  if (isMobile(page)) await expect(page.locator(".bottom-bar").getByRole("link", { name: "Code" })).toHaveAttribute("href", `${P}/-/tree/feature/checkout`);
  else await expect(page.locator(".sidebar").getByRole("link", { name: "Commits" })).toHaveAttribute("href", `${P}/-/commits/feature/checkout`);
  await page.keyboard.press("Control+k");
  await page.getByRole("dialog", { name: "Search" }).locator("input").fill("e2e/blog");
  await expect(page.getByRole("dialog", { name: "Search" }).getByRole("option", { selected: true })).toContainText("e2e/blog");
  await page.keyboard.press("Enter");
  await at(page, "/e2e/blog");
  // a project opened shows its menu; Code shows its pages, on the default branch
  const code = page.locator(isMobile(page) ? ".bottom-bar" : ".sidebar").getByRole("link", { name: "Code" });
  await expect(code).toHaveAttribute("href", "/e2e/blog/-/tree/main");
  await code.click();
  await expect(page.locator(isMobile(page) ? ".page-tabs" : ".sidebar").getByRole("link", { name: "Commits" })).toHaveAttribute("href", "/e2e/blog/-/commits/main");
});

test("Enter on a focused link is not taken by the tree shortcut", async ({ page }) => {
  await page.goto(`${P}/-/tree/main/src`);
  // a folder's History, once: under its name beside the tree, on a phone in its toolbar
  const history = page.getByRole("link", { name: "History", exact: true });
  await expect(history).toBeVisible();
  await page.keyboard.press("j"); // a tree entry is now selected
  await history.focus();
  await page.keyboard.press("Enter");
  await at(page, `${P}/-/commits/main/src`);
});

test("the tree stays on the left: a folder is an empty view beside it, a file is read beside it", async ({ page }) => {
  test.skip(isMobile(page), "on a phone the tree is a folder's page (the next test)");
  await page.goto(`${P}/-/tree/main`);
  const tree = page.locator("nav.file-tree");
  const item = (name: string) => tree.getByRole("treeitem", { name, exact: true });
  await expect(item("src")).toBeVisible();
  await expect(page.locator(".files-pick")).toContainText("Pick a file in the tree");
  const left = async () => (await tree.boundingBox())!.x;
  const x = await left();
  // in place: its arrow opens it, the page stays
  await item("src").locator(".ft-toggle").click();
  await expect(item("cart.rs")).toBeVisible();
  await at(page, `${P}/-/tree/main`);
  // its name: its page, current in the tree; the bar above its view has its History, then Edit
  // (the web IDE) and Clone
  await item("src").getByRole("link").click();
  await at(page, `${P}/-/tree/main/src`);
  await expect(item("src")).toHaveAttribute("aria-current", "page");
  const band = page.locator(".files-band");
  await expect(band.getByRole("link", { name: "History", exact: true })).toHaveAttribute("href", `${P}/-/commits/main/src`);
  await expect(band.getByRole("link", { name: "Edit", exact: true })).toHaveAttribute("href", `${P}/-/ide/main`);
  await expect(band.getByRole("button", { name: "Clone" })).toBeVisible();
  // a file: read beside the same tree, which has not moved; no path above it. The whole row
  // opens it, not only its name
  const cart = (await item("cart.rs").boundingBox())!;
  await page.mouse.click(cart.x + cart.width - 4, cart.y + cart.height / 2);
  await at(page, `${P}/-/blob/main/src/cart.rs`);
  expect(await left()).toBe(x);
  await expect(page.locator(".crumbs")).toHaveCount(0);
  await expect(page.getByRole("link", { name: "History", exact: true })).toHaveCount(1);
  await expect(page.getByRole("combobox", { name: "Branch or tag" })).toHaveCount(1);
  // its blame is the same page, Blame chosen
  await page.getByRole("radio", { name: "Blame" }).click();
  await at(page, `${P}/-/blame/main/src/cart.rs`);
  await expect(page.locator(".blame-gut.start").first()).toBeVisible();
  await expect(page.locator(".blob-commit")).toBeVisible();
  await page.getByRole("radio", { name: "Code" }).click();
  await at(page, `${P}/-/blob/main/src/cart.rs`);
  // folded away: the branch and the search come above the file, still no path
  await page.getByRole("button", { name: "Hide the files" }).click();
  await expect(page.getByRole("combobox", { name: "Branch or tag" })).toHaveCount(1);
  await expect(page.locator(".crumbs")).toHaveCount(0);
  await page.getByRole("button", { name: "Show the files" }).click();
  // a folder that is not there: not found, not a view of nothing
  await page.goto(`${P}/-/tree/main/no-such-folder`);
  await expect(page.getByRole("heading", { name: "Not found" })).toBeVisible();
});

test("on a phone the tree is a folder's page: a folder opens in place, its name opens its page", async ({ page }) => {
  test.skip(!isMobile(page), "beside the code on a wider screen (the test above)");
  await page.goto(`${P}/-/tree/main`);
  const row = (name: string) => page.locator(".files-tree .tree-row", { has: page.locator(".tree-name", { hasText: new RegExp(`^${name}$`) }) });
  await expect(row("src")).toBeVisible();
  // in place: the page stays, src's files come under it with when they last changed
  await page.getByRole("button", { name: "Expand src" }).click();
  await expect(row("cart.rs")).toBeVisible();
  await at(page, `${P}/-/tree/main`);
  await page.getByRole("button", { name: "Collapse src" }).click();
  await expect(row("cart.rs")).toHaveCount(0);
  // with the keyboard: j to it, → opens it in place, ← closes it
  const names = await page.locator(".files-tree .tree-row[data-row] .tree-name").allTextContents();
  for (let i = 0; i <= names.indexOf("src"); i++) await page.keyboard.press("j");
  await expect(row("src")).toHaveClass(/selected/);
  await page.keyboard.press("ArrowRight");
  await expect(row("cart.rs")).toBeVisible();
  await page.keyboard.press("ArrowLeft");
  await expect(row("cart.rs")).toHaveCount(0);
  // its name: its page, the folder current, its History in the toolbar
  await row("src").locator(".tree-name").click();
  await at(page, `${P}/-/tree/main/src`);
  await expect(row("src")).toHaveAttribute("aria-current", "page");
  await expect(page.locator(".files-bar").getByRole("link", { name: "History" })).toHaveAttribute("href", `${P}/-/commits/main/src`);
  // a file, from anywhere on its row (here when it last changed): one head, Code | Blame,
  // History once, no path above it
  const cart = (await row("cart.rs").boundingBox())!;
  await row("cart.rs").click({ position: { x: cart.width - 4, y: cart.height / 2 } });
  await at(page, `${P}/-/blob/main/src/cart.rs`);
  await expect(page.getByRole("link", { name: "History", exact: true })).toHaveCount(1);
  await expect(page.locator(".crumbs")).toHaveCount(0);
  await page.getByRole("radio", { name: "Blame" }).click();
  await at(page, `${P}/-/blame/main/src/cart.rs`);
  await expect(page.locator(".blame-gut.start").first()).toBeVisible();
});

test("search issues and merge requests: in the project, its organization, everywhere", async ({ page }) => {
  await page.goto(P);
  await expect(page.locator(".page-head h1")).toBeVisible();
  await page.keyboard.press("Control+k");
  const dialog = page.getByRole("dialog", { name: "Search" });
  await dialog.locator("input").fill("discounts");
  // where to search for it, over what is found, which Enter opens: this project's by its short reference
  const places = dialog.getByRole("group", { name: "Search for “discounts”" }).getByRole("option");
  await expect(places).toHaveText([/^In Shop/, "In E2E", "Everywhere", /^Code in Shop/]);
  await expect(dialog.getByRole("option", { name: /Checkout with discounts/ })).toHaveText(/!1$/);
  await expect(dialog.getByRole("option", { selected: true })).toHaveText(/Checkout with discounts/);
  await page.keyboard.press("Shift+Enter");
  await expect(page).toHaveURL(/\/search\?q=discounts&project_id=\d+$/);
  const where = page.getByRole("navigation", { name: "Where" }).getByRole("button");
  await expect(where).toHaveText(["In Shop", "In E2E", "Everywhere"]);
  await expect(where.first()).toHaveAttribute("aria-pressed", "true");
  // a project has no Projects tab
  await expect(page.getByRole("button", { name: /^Projects/ })).toHaveCount(0);
  // no issue has it in its title: the page opens on the merge requests, the word marked
  await expect(page.getByRole("button", { name: /Merge requests/ })).toHaveAttribute("aria-pressed", "true");
  await expect(page.getByRole("link", { name: "Checkout with discounts" }).locator("mark")).toHaveText("discounts");
  await page.getByRole("radio", { name: "Merged" }).click();
  await expect(page.getByText("No merged merge request matches “discounts”.")).toBeVisible();
  // further, and still while something else is typed; then the way back
  await where.nth(1).click();
  await expect(page).toHaveURL(/in=organization/);
  await page.getByRole("searchbox", { name: "Search…" }).fill("e2e/shop");
  await expect(page).toHaveURL(/\/search\?project_id=\d+&in=organization&q=e2e%2Fshop/);
  await page.getByRole("button", { name: /^Projects/ }).click();
  await expect(page.locator(".project-row", { hasText: "e2e/shop" }).first()).toBeVisible();
  await where.first().click();
  await expect(page.getByRole("button", { name: /^Projects/ })).toHaveCount(0);
  await expect(page.getByText("Nothing in Shop has “e2e/shop” in its title.")).toBeVisible();
  // a project found is its row of the Projects page: its picture, its address with the word marked, who can see it
  const project = `${SEED.group}/${SEED.project}`;
  await page.goto(`/search?q=${SEED.project}&scope=projects`);
  const row = page.locator(".project-row", { has: page.getByRole("link", { name: project, exact: true }) });
  await expect(row.locator(".tile")).toBeVisible();
  await expect(row.locator("mark")).toHaveText(SEED.project);
  await expect(row.locator(".vis")).toHaveText(/Private|Internal|Public/);
  // and Ctrl+K draws it so
  await page.keyboard.press("Control+k");
  await dialog.locator("input").fill(project);
  await expect(dialog.getByRole("option", { name: new RegExp(`^${project}, (Private|Internal|Public)$`) }).locator(".tile")).toBeVisible();
  await page.keyboard.press("Escape");
  // a word in no title: the code, rather than nothing
  await page.getByRole("searchbox", { name: "Search…" }).fill("no-such-title-anywhere");
  await page.getByRole("link", { name: "Search the code" }).click();
  await expect(page).toHaveURL(/scope=code/);
  // a group of its own starts from itself
  await page.goto(`/${SEED.group}`);
  await expect(page.getByRole("heading", { name: "E2E" })).toBeVisible();
  await page.keyboard.press("Control+k");
  await dialog.locator("input").fill("discounts");
  await expect(places).toHaveText([/^In E2E/, "Everywhere", /^Code in E2E/]);
  await expect(dialog.getByRole("option", { name: /Checkout with discounts/ })).toHaveText(/shop!1$/);
  // what is not there is said, with the way to all the rest (a link from before holds a path)
  await page.goto("/search?q=discounts&project_id=e2e%2Fgone");
  await page.getByRole("link", { name: "Search everywhere" }).click();
  await expect(page).toHaveURL(/\/search\?q=discounts$/);
  await expect(page.getByRole("link", { name: "Checkout with discounts" })).toBeVisible();
  await expect(where).toHaveCount(0);
});

test("a search follows a project that moved, into an organization called by a number", async ({ page }) => {
  const api = await apiCall(page);
  const n = `${1_000_000 + (Date.now() % 1_000_000)}`;
  const was = await api("post", "/groups", { name: `Was ${n}`, path: `was-${n}` });
  const now = await api("post", "/groups", { name: `Now ${n}`, path: n });
  const project = await api("post", "/projects", { name: "Lamp", path: "lamp", namespace_id: was.id });
  try {
    await api("post", `/projects/${project.id}/issues`, { title: `A lantern ${n}` });
    const found = page.getByRole("link", { name: `A lantern ${n}` });
    const where = page.getByRole("navigation", { name: "Where" }).getByRole("button");
    await page.goto(`/search?q=lantern&project_id=${project.id}&in=organization`);
    await expect(where).toHaveText(["In Lamp", `In Was ${n}`, "Everywhere"]);
    await expect(found).toBeVisible();
    await api("post", `/projects/${project.id}/transfer`, { namespace_id: now.id });
    await page.reload();
    await expect(where).toHaveText(["In Lamp", `In Now ${n}`, "Everywhere"]);
    await expect(where.nth(1)).toHaveAttribute("aria-pressed", "true");
    await expect(found).toBeVisible();
    // and from the organization itself
    await page.goto(`/${n}`);
    await expect(page.getByRole("heading", { name: `Now ${n}` })).toBeVisible();
    await page.keyboard.press("Control+k");
    await page.getByRole("dialog", { name: "Search" }).locator("input").fill("lantern");
    await page.keyboard.press("Shift+Enter");
    await expect(page).toHaveURL(new RegExp(`group_id=${now.id}$`));
    await expect(found).toBeVisible();
  } finally {
    await page.goto("about:blank");
    await api("delete", `/projects/${project.id}`);
    for (const g of [was, now]) await api("delete", `/groups/${g.id}`);
  }
});

test("whoever does not read a project's code is not offered to search it", async ({ page, browser }) => {
  const api = await apiCall(page);
  const n = Date.now() % 1_000_000;
  const username = `guest${n}`;
  const pw = "a-long-test-password";
  const group = await api("post", "/groups", { name: `Attic ${n}`, path: `attic-${n}` });
  const project = await api("post", "/projects", { name: "Trunk", path: "trunk", namespace_id: group.id });
  const user = await api("post", "/admin/users", { username, email: `${username}@example.com`, password: pw });
  const ctx = await browser.newContext({ storageState: { cookies: [], origins: [] } });
  try {
    await api("post", `/projects/${project.id}/members`, { username, access_level: "guest" });
    const g = await ctx.newPage();
    await g.goto("/login");
    await g.getByLabel("Username or email").fill(username);
    await g.getByLabel("Password").fill(pw);
    await g.getByRole("button", { name: "Sign in", exact: true }).click();
    await expect.poll(() => g.evaluate(() => location.pathname)).not.toBe("/login");
    await g.goto(`/${project.full_path}`);
    await expect(g.locator(".page-head h1")).toBeVisible();
    await g.keyboard.press("Control+k");
    await g.getByRole("dialog", { name: "Search" }).locator("input").fill("needle");
    // the code of the nearest place where they may read some
    const places = g.getByRole("group", { name: "Search for “needle”" }).getByRole("option");
    await expect(places).toHaveText([/^In Trunk/, `In Attic ${n}`, "Everywhere", new RegExp(`^Code in Attic ${n}`)]);
    await g.keyboard.press("Shift+Enter");
    await expect(g.getByText("Nothing in Trunk has “needle” in its title.")).toBeVisible();
    await expect(g.getByRole("link", { name: "Search the code" })).toHaveCount(0);
    const code = g.getByRole("button", { name: "Code", exact: true });
    await expect(code).toHaveCount(0);
    // where it is offered, it answers: from the page, then from Ctrl+K
    await g.getByRole("button", { name: `In Attic ${n}` }).click();
    await expect(g.getByText(`Nothing in Attic ${n} has “needle” in its title.`)).toBeVisible();
    await code.click();
    const none = g.getByText("No code matches “needle”.");
    await expect(none).toBeVisible();
    await g.goto(`/${project.full_path}`);
    await expect(g.locator(".page-head h1")).toBeVisible();
    await g.keyboard.press("Control+k");
    await g.getByRole("dialog", { name: "Search" }).locator("input").fill("needle");
    await expect(places).toHaveCount(4);
    await g.keyboard.press("Control+Enter");
    await expect(g).toHaveURL(new RegExp(`project_id=${project.id}&in=organization&scope=code`));
    await expect(none).toBeVisible();
    await expect(g.locator("main .alert.error")).toHaveCount(0);
  } finally {
    await ctx.close();
    await api("delete", `/admin/users/${user.id}`);
    await page.goto("about:blank");
    await api("delete", `/projects/${project.id}`);
    await api("delete", `/groups/${group.id}`);
  }
});

test("tips go with a click, and do not come back when a popover closes", async ({ page }) => {
  test.skip(isMobile(page), "hover needs a pointer");
  await page.goto("/");
  const tip = page.locator(".tip");
  // the avatar's tip: shown on hover, gone once the menu is open
  await page.locator(".avatar-btn").hover();
  await expect(tip).toHaveText(ADMIN);
  await page.locator(".avatar-btn").click();
  // (the click focuses the button: a tip asked for by that focus would show after its delay)
  await page.waitForTimeout(600);
  await expect(tip).toHaveCount(0);
  await page.mouse.click(500, 500);
  // the bell: closing its list hands the focus back to the button, the pointer
  // being elsewhere: no tip may stay there
  await page.locator(".inbox-btn").click();
  await expect(page.locator(".inbox")).toBeVisible();
  await page.mouse.click(500, 500);
  await expect(page.locator(".inbox")).toHaveCount(0);
  await page.waitForTimeout(600);
  await expect(tip).toHaveCount(0);
});

test("Back opens no card by itself: it leaves the pointer on the row that was clicked", async ({ page }) => {
  test.skip(isMobile(page), "hover needs a pointer");
  await page.goto(`${P}/-/merge_requests`);
  const row = page.getByRole("link", { name: "Checkout with discounts" });
  const card = page.locator(".hover-card");
  await row.hover();
  await expect(card).toContainText("Checkout with discounts");
  await row.click();
  await expect(page.locator(".mr-title")).toHaveText("Checkout with discounts");
  await page.goBack();
  await expect(row).toBeVisible();
  await page.waitForTimeout(800);
  await expect(card).toHaveCount(0);
  // the pointer moves, on the same row: its card comes
  await row.hover({ position: { x: 6, y: 6 } });
  await expect(card).toContainText("Checkout with discounts");
});

test("a window's tips are over it, and go with it", async ({ page }) => {
  test.skip(isMobile(page), "hover needs a pointer");
  await page.goto("/profile/security");
  await page.getByRole("button", { name: "Set up" }).click();
  const window = page.getByRole("dialog");
  const tip = page.locator(".tip");
  await window.getByRole("button", { name: "Show" }).hover();
  await expect(tip).toHaveText("Show the password");
  // what is seen where the tip is: the tip, not the window (it lets the pointer through)
  const seen = await tip.evaluate((el) => {
    el.style.pointerEvents = "auto";
    const r = el.getBoundingClientRect();
    return document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2) === el;
  });
  expect(seen).toBe(true);
  await page.keyboard.press("Escape");
  await expect(window).toHaveCount(0);
  await expect(tip).toHaveCount(0);
});

test("every page names its tab, what it shows first", async ({ page }) => {
  // a list page: its title, its project, the site
  await page.goto(`${P}/-/merge_requests`);
  await expect(page).toHaveTitle(`Merge requests · ${P.slice(1)} · Forgust`);
  // a page of one thing: its own name (the seed's first merge request)
  await page.goto(`${P}/-/merge_requests/1`);
  await expect(page).toHaveTitle(`Checkout with discounts · Merge request !1 · ${P.slice(1)} · Forgust`);
  // a file at a branch
  await page.goto(`${P}/-/blob/main/README.md`);
  await expect(page).toHaveTitle(`README.md at main · ${P.slice(1)} · Forgust`);
  // what is not there says so, though its page named itself first
  await page.goto(`${P}/-/pipelines/999999`);
  await expect(page).toHaveTitle(`Not found · ${P.slice(1)} · Forgust`);
  // and leads back to the project, then Home
  const lost = page.locator(".lost");
  await expect(lost.getByRole("link")).toHaveText([/^Back to /, "Home"]);
  await expect(lost.getByRole("link").first()).toHaveAttribute("href", P);
  // a group's address too; where there is neither, Home alone
  await page.goto(`${P.slice(0, P.lastIndexOf("/"))}/-/no-such-page`);
  await expect(lost.getByRole("heading", { name: "Not found" })).toBeVisible();
  await expect(lost.getByRole("link")).toHaveCount(2);
  await page.goto("/no-one/nothing");
  await expect(lost.getByRole("link")).toHaveText(["Back to Home"]);
  // outside a project: the page, then the site
  await page.goto("/new/project");
  await expect(page).toHaveTitle("New project · Forgust");
  // a field that holds a path is kept as typed
  await expect(page.getByLabel("Path")).toHaveAttribute("autocapitalize", "none");
});

test("removing a member or a share asks first, and Cancel keeps them", async ({ page }) => {
  const { project, web, api, remove } = await freshProject(page, "members", { "README.md": "# Members\n" });
  const username = `member${project.id}`;
  const user = await api("post", "/admin/users", { username, email: `${username}@example.com`, password: "a-long-test-password" });
  const group = await api("post", "/groups", { name: `Share ${project.id}`, path: `share-${project.id}` });
  try {
    await api("post", `/projects/${project.id}/members`, { username, access_level: "developer" });
    await api("post", `/projects/${project.id}/shares`, { group_id: group.id, max_access_level: "developer" });
    await page.goto(`${web}/-/members`);
    const member = page.locator(".item", { hasText: `@${username}` });
    const dialog = page.getByRole("alertdialog");
    // asked; Cancel keeps them
    await member.getByRole("button", { name: "Remove" }).click();
    await expect(dialog).toContainText(`@${username} loses their direct access to this project`);
    await dialog.getByRole("button", { name: "Cancel" }).click();
    await expect(dialog).toHaveCount(0);
    await expect(member).toBeVisible();
    // confirmed: gone
    await member.getByRole("button", { name: "Remove" }).click();
    await dialog.getByRole("button", { name: "Remove" }).click();
    await expect(member).toHaveCount(0);
    // a share likewise
    const share = page.locator(".item", { hasText: `share-${project.id}` });
    await share.getByRole("button", { name: "Unshare" }).click();
    await expect(dialog).toContainText(`Unshare the group`);
    await dialog.getByRole("button", { name: "Unshare" }).click();
    await expect(share).toHaveCount(0);
  } finally {
    await api("delete", `/admin/users/${user.id}`);
    await api("delete", `/groups/${group.id}`);
    await remove();
  }
});

test("adding a member or sharing with a group suggests as you type, and keeps the window on Esc", async ({ page }) => {
  const { project, web, api, remove } = await freshProject(page, "pickers", { "README.md": "# Pickers\n" });
  const id = project.id;
  const username = `picked${id}`;
  const user = await api("post", "/admin/users", { username, name: `Picked Person ${id}`, email: `${username}@example.com`, password: "a-long-test-password" });
  const group = await api("post", "/groups", { name: `Pick ${id}`, path: `pick-${id}` });
  const team = await api("post", "/groups", { name: `Team ${id}`, path: `team-${id}`, parent_id: group.id });
  try {
    await page.goto(`${web}/-/members`);
    const win = page.getByRole("dialog");
    const list = page.getByRole("listbox");
    // a person, by part of their name: the field starts focused, the first suggestion is highlighted
    await page.getByRole("button", { name: "Add a member" }).click();
    const who = win.getByLabel("Username");
    await expect(who).toBeFocused();
    // clicked empty, it lists people at once; one picked there fills the field, and the window
    // stays (nothing was typed: the list is not a click outside it)
    await who.click();
    const first = list.getByRole("option").first();
    const picked = (await first.locator(".select-hint").innerText()).replace(/^@/, "");
    await first.click();
    await expect(who).toHaveValue(picked);
    await expect(win).toBeVisible();
    await who.fill("");
    await who.pressSequentially(`person ${id}`);
    const option = list.getByRole("option");
    await expect(option).toHaveCount(1);
    await expect(option).toContainText(`@${username}`);
    await expect(option).toHaveAttribute("data-highlighted", "");
    // Esc closes the suggestions, not the window; the arrow brings them back
    await who.press("Escape");
    await expect(list).toHaveCount(0);
    await expect(win).toBeVisible();
    await who.press("ArrowDown");
    await expect(option).toHaveAttribute("data-highlighted", "");
    // Enter puts the username in the field, the next Enter adds them
    await who.press("Enter");
    await expect(who).toHaveValue(username);
    await expect(win).toBeVisible();
    await who.press("Enter");
    await expect(win).toHaveCount(0);
    await expect(page.locator(".item", { hasText: `@${username}` })).toBeVisible();
    // once a member, they say so, and the button changes their role
    await page.getByRole("button", { name: "Add a member" }).click();
    await who.pressSequentially(username);
    await expect(option.first()).toContainText("Member · developer");
    await option.first().click();
    await expect(who).toHaveValue(username);
    await expect(win.getByRole("button", { name: "Change role" })).toBeVisible();
    await win.getByRole("button", { name: "Cancel" }).click();
    await expect(win).toHaveCount(0);

    // a subgroup, by its name: a click puts its path in the field
    await page.getByRole("button", { name: "Share with a group" }).click();
    const path = win.getByLabel("Group path");
    await path.pressSequentially(`team ${id}`);
    await list.getByRole("option", { name: new RegExp(`pick-${id}/team-${id}`) }).click();
    await expect(path).toHaveValue(`pick-${id}/team-${id}`);
    await win.getByRole("button", { name: "Share", exact: true }).click();
    await expect(win).toHaveCount(0);
    await expect(page.locator(".item", { hasText: `pick-${id}/team-${id}` })).toBeVisible();
  } finally {
    await api("delete", `/projects/${id}/shares/${team.id}`).catch(() => undefined);
    await api("delete", `/admin/users/${user.id}`);
    await api("delete", `/groups/${team.id}`);
    await api("delete", `/groups/${group.id}`);
    await remove();
  }
});

test("in a small window the names stay whole, a list's button within its list, and the crumbs end on the page", async ({ page }) => {
  test.skip(isMobile(page), "between a phone and a wide screen, the menu open");
  // a list with all the filters it may have: by label, by milestone
  const api = await apiCall(page);
  const { id } = await api("get", `/resolve?path=${P.slice(1)}`);
  const n = Date.now() % 1_000_000;
  const label = await api("post", `/projects/${id}/labels`, { name: `small-window-${n}` });
  const milestone = await api("post", `/projects/${id}/milestones`, { title: `Small window ${n}` });
  try {
    for (const width of [920, 1024, 1200]) {
      await page.setViewportSize({ width, height: 800 });
      const whole = async (text: Locator, what: string) => {
        await expect(text).toBeVisible();
        expect(await text.evaluate((e) => e.scrollWidth - e.clientWidth), `${what} at ${width} px`).toBeLessThanOrEqual(1);
      };
      // the default branch, whatever its marks
      await page.goto(`${P}/-/branches`);
      await whole(page.locator(".ref-default .ref-name"), "the branch's name");
      // the filters give way before the button does
      for (const [kind, name] of [["merge_requests", "New merge request"], ["issues", "New issue"]]) {
        await page.goto(`${P}/-/${kind}`);
        await expect(page.locator(".list-toolbar .select")).toHaveCount(2);
        // the row is as wide as the list under it
        const row = (await page.locator(".list-toolbar").boundingBox())!;
        const add = (await page.locator(".list-toolbar").getByRole("link", { name }).boundingBox())!;
        expect(add.x + add.width, `${name} at ${width} px`).toBeLessThanOrEqual(row.x + row.width + 1);
      }
      // where one is, whole; its first column no narrower than on a phone
      await page.goto(`${P}/-/merge_requests/1`);
      await whole(page.locator(".breadcrumbs .current"), "the last crumb");
      const main = (await page.locator(".mr-main").boundingBox())!;
      expect(main.width, `the merge request's column at ${width} px`).toBeGreaterThan(358);
    }
  } finally {
    await api("delete", `/projects/${id}/labels/${label.id}`);
    await api("delete", `/projects/${id}/milestones/${milestone.id}`);
  }
});
