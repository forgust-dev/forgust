import type { Locator } from "@playwright/test";
import { test, expect, ADMIN, P, at, freshProject, isMobile } from "./fixtures";

const MR = `${P}/-/merge_requests/1`;

test("diff is syntax highlighted, with a file list and sticky header", async ({ page }) => {
  await page.goto(`${MR}/diffs`);
  await expect(page.locator(".diff-line.add").first()).toBeVisible();
  // server-side highlighting: token spans inside diff lines
  await expect(page.locator(".diff-line .code-text span[class^='hl-']").first()).toBeVisible();
  if (isMobile(page)) {
    await expect(page.locator(".diff-tree")).toHaveCount(0);
    await expect(page.locator(".seg")).toHaveCount(0);
    // one column of numbers: each line's own
    await expect(page.locator(".diff-line.add").first().locator(".n")).toHaveCount(1);
    await expect(page.locator(".diff-line.add").first().locator(".n")).toContainText(/\d/);
    await expect(page.locator(".diff-line.del").first().locator(".n")).toContainText(/\d/);
    return;
  }
  await expect(page.locator(".diff-line.add").first().locator(".n")).toHaveCount(2);
  const tree = page.locator(".diff-tree");
  await expect(tree.locator(".diff-tree-item")).toHaveCount(9);
  await tree.locator(".diff-tree-item", { hasText: "app.ts" }).click();
  await expect(page.locator(".diff-sticky .diff-head, .diff-head").filter({ hasText: "web/app.ts" }).first()).toBeInViewport();
  await expect(tree.locator(".diff-tree-item.active")).toContainText("app.ts");
});

test("] walks to the last file and the list follows", async ({ page }) => {
  test.skip(isMobile(page), "the file list is desktop-only");
  await page.goto(`${MR}/diffs`);
  await expect(page.locator(".diff-tree-item")).toHaveCount(9);
  for (let i = 0; i < 8; i++) await page.keyboard.press("]");
  await expect(page.locator(".diff-tree-item.active")).toContainText("app.ts");
});

test("a diff of many files draws those of the list in view, and goes to any of them", async ({ page }) => {
  test.skip(isMobile(page), "the file list is desktop-only");
  const { project, web, api, remove } = await freshProject(page, "many", { "README.md": "one\n" });
  try {
    const actions = Array.from({ length: 100 }, (_, i) => ({ action: "create", file_path: `gen/f${String(i).padStart(3, "0")}.txt`, content: `line ${i}\n` }));
    await api("post", `/projects/${project.id}/repository/commits`, { branch: "many", start_branch: "main", commit_message: "Many files", actions });
    const mr = await api("post", `/projects/${project.id}/merge_requests`, { source_branch: "many", target_branch: "main", title: "Many files" });
    await page.goto(`${web}/-/merge_requests/${mr.iid}/diffs`);
    const items = page.locator(".diff-tree-item");
    await expect(items.first()).toContainText("f000.txt");
    await expect(page.locator(".diff-tree-item.active")).toContainText("f000.txt");
    expect(await items.count()).toBeLessThan(60);
    // the list scrolls as far as its last file, which opens
    await page.locator(".diff-tree").evaluate((el) => el.scrollTo(0, el.scrollHeight));
    await items.filter({ hasText: "f099.txt" }).click();
    await expect(page.locator(".diff-tree-item.active")).toContainText("f099.txt");
    await expect(page.locator(".diff-head").filter({ hasText: "gen/f099.txt" }).first()).toBeInViewport();
  } finally {
    await remove();
  }
});

test("a diff's tools are one line; what one push changed takes the place of all of it", async ({ page }) => {
  const { project, web, api, remove } = await freshProject(page, "pushes", { "count.txt": "one\n" });
  try {
    const commit = (content: string, from?: string) =>
      api("post", `/projects/${project.id}/repository/commits`, { branch: "count", start_branch: from, commit_message: "Count on", actions: [{ action: "update", file_path: "count.txt", content }] });
    await commit("one\ntwo\n", "main");
    const mr = await api("post", `/projects/${project.id}/merge_requests`, { source_branch: "count", title: "Count further" });
    const added = page.locator(".diff-line.add");
    const which = page.getByRole("combobox", { name: "Which changes" });
    // pushed once: nothing to choose from
    await page.goto(`${web}/-/merge_requests/${mr.iid}/diffs`);
    await expect(added).toHaveCount(1);
    await expect(which).toHaveCount(0);
    // the keys are in "?"'s window, not beside the tools
    await expect(page.locator(".diff-toolbar kbd")).toHaveCount(0);
    await commit("one\ntwo\nthree\n");
    await expect.poll(async () => (await api("get", `/projects/${project.id}/merge_requests/${mr.iid}`)).versions.length).toBe(2);
    await page.reload();
    await expect(added).toHaveCount(2);
    if (!isMobile(page)) expect((await page.locator(".diff-toolbar").boundingBox())!.height).toBeLessThan(40);
    // the second push alone: until it comes, what is there stays, the choice still in hand
    let come = () => {};
    const held = new Promise<void>((resolve) => (come = resolve));
    await page.route(/from_version=1/, async (route) => (await held, route.continue()));
    await which.click();
    await page.getByRole("option", { name: /^Pushed / }).click();
    await expect(page.locator(".diff-layout")).toHaveAttribute("aria-busy", "true");
    await expect(added).toHaveCount(2);
    await expect(which).toBeFocused();
    come();
    await expect(added).toHaveCount(1);
    await expect(added).toContainText("three");
    await expect(page.locator(".diff-layout")).not.toHaveAttribute("aria-busy");
    await expect(which).toBeFocused();
  } finally {
    await remove();
  }
});

test("split view pairs removals with additions and is remembered", async ({ page }) => {
  test.skip(isMobile(page), "split view is desktop-only");
  await page.goto(`${MR}/diffs`);
  await page.getByRole("button", { name: "Split" }).click();
  const pair = page.locator(".diff-line.pair").filter({ has: page.locator(".half.del") }).filter({ has: page.locator(".half.add") }).first();
  await expect(pair).toBeVisible();
  // a side with no line is as high as the other, not more
  const alone = page.locator(".diff-line.pair", { has: page.locator(".half.empty") }).first();
  expect((await alone.boundingBox())!.height).toBeLessThan(60);
  await page.reload();
  await expect(page.getByRole("button", { name: "Split" })).toHaveAttribute("aria-pressed", "true");
  await page.getByRole("button", { name: "Unified" }).click();
  await expect(page.locator(".diff-line.pair")).toHaveCount(0);
});

test("a diff opens with its comments, not before them", async ({ page }) => {
  let come = () => {};
  const held = new Promise<void>((resolve) => (come = resolve));
  await page.route(/\/merge_requests\/1\/notes/, async (route) => (await held, route.continue()));
  const read = page.waitForResponse(/\/merge_requests\/1\/diff/);
  await page.goto(`${MR}/diffs`);
  await read;
  // longer than a page on its way waits for (0.4 s): no lines that the comments would then push
  await page.waitForTimeout(700);
  await expect(page.locator(".diff-line")).toHaveCount(0);
  come();
  await expect(page.locator(".diff-line").first()).toBeVisible();
  await expect(page.getByText("Should the discount be capped?")).toBeAttached();
});

test("] and n move through files and unresolved threads", async ({ page }) => {
  await page.goto(`${MR}/diffs`);
  await expect(page.locator(".diff-line").first()).toBeVisible();
  await page.keyboard.press("n");
  await expect(page.getByText("Should the discount be capped?")).toBeInViewport();
  const y0 = await page.evaluate(() => scrollY);
  await page.keyboard.press("]");
  await expect.poll(() => page.evaluate(() => scrollY)).not.toBe(y0);
});

test("comment preview renders Markdown on the server", async ({ page }) => {
  await page.goto(MR);
  const editor = page.locator(".md-editor").last();
  await editor.locator("textarea").fill("This is **bold**");
  await editor.getByRole("tab", { name: "Preview" }).click();
  await expect(editor.locator(".md-preview strong")).toHaveText("bold");
  await editor.getByRole("tab", { name: "Write" }).click();
  await expect(editor.locator("textarea")).toHaveValue("This is **bold**");
});

test("details panel collapses; actions confirm with a toast", async ({ page }) => {
  await page.goto(MR);
  const panel = page.getByRole("complementary", { name: "Merge request details" });
  await expect(panel).toBeVisible();
  // closed and reopened from its head, as an issue is; the panel holds no Close
  const head = page.locator(".detail-head");
  await expect(panel.getByRole("button", { name: "Close merge request" })).toHaveCount(0);
  await head.getByRole("button", { name: "Close merge request" }).click();
  await expect(page.locator(".toast.ok")).toContainText("closed");
  await head.getByRole("button", { name: "Reopen merge request" }).click();
  await expect(page.locator(".toast.ok").last()).toContainText("reopened");
  // the pile closes up at once: the first one takes the place of the one dismissed
  const pile = page.locator(".toast");
  await pile.last().evaluate((t) => Promise.all(t.getAnimations().map((a) => a.finished)));
  const foot = (await pile.last().boundingBox())!.y;
  await pile.last().getByRole("button", { name: "Dismiss" }).click();
  await expect(page.locator(".toast.ok")).toHaveCount(1);
  await expect.poll(async () => (await pile.first().boundingBox())!.y).toBeCloseTo(foot, 0);
  // out of the way of what a phone shows under it
  await pile.first().getByRole("button", { name: "Dismiss" }).click();
  await expect(pile).toHaveCount(0);
  // the comment box closes and reopens it too, as an issue's does
  const activity = page.getByRole("region", { name: "Activity" });
  await activity.getByRole("button", { name: "Close merge request" }).click();
  await expect(head.getByRole("button", { name: "Reopen merge request" })).toBeVisible();
  await activity.getByRole("button", { name: "Reopen merge request" }).click();
  await expect(head.getByRole("button", { name: "Close merge request" })).toBeVisible();
  // on a phone: whether it can merge, what it says, then its details, always: no button folds them
  if (isMobile(page)) {
    const top = async (l: Locator) => (await l.boundingBox())!.y;
    const says = page.getByRole("region", { name: "Description" });
    expect(await top(page.locator(".readiness"))).toBeLessThan(await top(says));
    expect(await top(says)).toBeLessThan(await top(panel));
    expect(await top(panel)).toBeLessThan(await top(activity));
    await expect(page.getByRole("button", { name: "Toggle details panel" })).toHaveCount(0);
    return;
  }
  await page.getByRole("button", { name: "Toggle details panel" }).click();
  await expect(panel).toHaveCount(0);
  await page.reload();
  await expect(page.getByRole("complementary", { name: "Merge request details" })).toHaveCount(0);
  await page.getByRole("button", { name: "Toggle details panel" }).click();
  await expect(page.getByRole("complementary", { name: "Merge request details" })).toBeVisible();
});

test("MR list prefetches on hover", async ({ page }) => {
  await page.goto(`${P}/-/merge_requests`);
  const link = page.getByRole("link", { name: /Checkout with discounts/ });
  const req = page.waitForRequest((r) => /merge_requests\/1$/.test(new URL(r.url()).pathname));
  await link.hover();
  await req;
  await link.click();
  await at(page, MR);
});

test("a new merge request: its title follows its branch until written, and one it is no longer stacked on gives its target back", async ({ page }) => {
  const { project, web, api, remove } = await freshProject(page, "newmr", { "README.md": "# New\n" });
  try {
    // nothing to merge yet: said, not a form that cannot be sent
    await page.goto(`${web}/-/merge_requests/new`);
    await expect(page.getByText("Nothing to merge yet")).toBeVisible();
    await expect(page.getByRole("button", { name: "Create merge request" })).toBeDisabled();

    for (const branch of ["gift-cards", "refund-twice"])
      await api("post", `/projects/${project.id}/repository/commits`, { branch, start_branch: "main", commit_message: `Start ${branch}`, actions: [{ action: "create", file_path: `${branch}.md`, content: "x\n" }] });
    const below = await api("post", `/projects/${project.id}/merge_requests`, { source_branch: "gift-cards", title: "Pay with a gift card" });

    await page.goto(`${web}/-/merge_requests/new`);
    const from = page.getByRole("combobox", { name: "Source branch" });
    const into = page.getByRole("combobox", { name: "Target branch" });
    const title = page.getByLabel("Title");
    const choose = async (box: typeof from, name: string | RegExp) => {
      await box.click();
      await page.getByRole("option", { name }).click();
      // its list fades out: gone before the next box opens, or both lists hold the option
      await expect(page.getByRole("listbox")).toHaveCount(0);
    };
    await choose(from, "refund-twice");
    await expect(title).toHaveValue("Refund twice");
    await choose(from, "gift-cards");
    await expect(title).toHaveValue("Gift cards");
    await title.fill("A refund is made once");
    await choose(from, "refund-twice");
    await expect(title).toHaveValue("A refund is made once");

    // into itself: said beside the branches
    await choose(into, "refund-twice");
    await expect(page.getByText("A branch does not merge into itself")).toBeVisible();
    await expect(page.getByRole("button", { name: "Create merge request" })).toBeDisabled();
    await choose(into, "main");

    const side = page.getByRole("complementary", { name: "Details" });
    const stack = side.getByRole("combobox", { name: "Stack on" });
    await choose(stack, /Pay with a gift card/);
    await expect(into).toContainText("gift-cards");
    await expect(into).toBeDisabled();
    await choose(stack, "Nothing");
    await expect(into).toContainText("main");
    await expect(into).toBeEnabled();
    await choose(stack, /Pay with a gift card/);

    await side.getByRole("group", { name: "Assignees" }).getByRole("button", { name: "Choose" }).click();
    await page.getByRole("option", { name: new RegExp(ADMIN) }).first().click();
    await page.keyboard.press("Escape");
    await side.getByRole("switch", { name: "Not ready to merge" }).click();
    // what it brings, under the form: the branch it is stacked on is not in it
    await expect(page.getByText("refund-twice.md").first()).toBeVisible();
    await expect(page.getByText("gift-cards.md")).toHaveCount(0);
    await page.getByRole("button", { name: "Create merge request" }).click();
    await at(page, new RegExp(`^${web}/-/merge_requests/\\d+$`));
    const made = await api("get", `/projects/${project.id}/merge_requests/${page.url().split("/").pop()}`);
    expect(made).toMatchObject({ source_branch: "refund-twice", target_branch: "gift-cards", title: "A refund is made once", draft: true, remove_source_branch: true, squash: false });
    expect(made.assignees.map((a: { username: string }) => a.username)).toEqual([ADMIN]);
    expect(made.stack.entries.map((m: { iid: number }) => m.iid)).toEqual([below.iid, made.iid]);
  } finally {
    await remove();
  }
});
