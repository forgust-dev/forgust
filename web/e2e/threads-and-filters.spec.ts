import { test, expect, freshProject } from "./fixtures";

test("an issue's comment takes replies, and its activity shows its comments or its history alone", async ({ page }) => {
  const { project, web, api, remove } = await freshProject(page, "threads", { "README.md": "# Threads\n" });
  try {
    const issue = await api("post", `/projects/${project.id}/issues`, { title: "Crash on start" });
    const notes = `/projects/${project.id}/issues/${issue.iid}/notes`;
    await api("post", notes, { body: "It crashes on start" });
    await page.goto(`${web}/-/issues/${issue.iid}`);
    const thread = () => page.locator(".thread", { hasText: "It crashes on start" });

    // a comment ends with one line: its reactions, then Reply
    const middle = async (name: string) => {
      const box = (await thread().getByRole("button", { name, exact: true }).boundingBox())!;
      return box.y + box.height / 2;
    };
    expect(Math.abs((await middle("Reply")) - (await middle("Add a reaction")))).toBeLessThan(3);
    // Reply opens a box under the comment; the reply stays in its thread
    await thread().getByRole("button", { name: "Reply", exact: true }).click();
    await thread().getByRole("textbox", { name: "Reply" }).fill("On which version?");
    await thread().getByRole("button", { name: "Reply", exact: true }).click();
    await expect(thread().locator(".note", { hasText: "On which version?" })).toBeVisible();
    await page.reload();
    await expect(thread().locator(".note", { hasText: "On which version?" })).toBeVisible();
    const list = await api("get", notes);
    const root = list.find((n: { body: string }) => n.body === "It crashes on start");
    expect(list.find((n: { body: string }) => n.body === "On which version?").parent_id).toBe(root.id);

    // the history alone, then the comments alone, as a merge request's
    await api("put", `/projects/${project.id}/issues/${issue.iid}`, { state_event: "close" });
    await page.reload();
    const activity = page.getByRole("region", { name: "Activity" });
    const shows = activity.getByRole("radiogroup", { name: "Show" });
    const closed = activity.locator(".tl-row:not(.boxed)", { hasText: /closed$/ });
    await expect(closed).toBeVisible();
    await shows.getByRole("radio", { name: "History" }).click();
    await expect(closed).toBeVisible();
    await expect(activity.getByText("It crashes on start")).toHaveCount(0);
    await shows.getByRole("radio", { name: "Comments" }).click();
    await expect(activity.getByText("It crashes on start")).toBeVisible();
    await expect(activity.getByText("On which version?")).toBeVisible();
    await expect(closed).toHaveCount(0);
    // a comment sent while the history shows alone brings everything back, so it is seen
    await shows.getByRole("radio", { name: "History" }).click();
    await page.getByRole("textbox", { name: "Comment" }).fill("Fixed in 2.1");
    await page.getByRole("button", { name: "Comment", exact: true }).click();
    await expect(activity.getByText("Fixed in 2.1")).toBeVisible();
    await expect(shows.getByRole("radio", { name: "All" })).toBeChecked();
  } finally {
    await remove();
  }
});

test("the merge request list filters by label and by milestone", async ({ page }) => {
  const { project, web, api, remove } = await freshProject(page, "mr-filters", { "README.md": "# Filters\n" });
  try {
    for (const branch of ["gift-cards", "refunds"])
      await api("post", `/projects/${project.id}/repository/commits`, { branch, start_branch: "main", commit_message: `Start ${branch}`, actions: [{ action: "create", file_path: `${branch}.md`, content: "x\n" }] });
    const gift = await api("post", `/projects/${project.id}/merge_requests`, { source_branch: "gift-cards", title: "Pay with a gift card" });
    await api("post", `/projects/${project.id}/merge_requests`, { source_branch: "refunds", title: "Refund twice" });
    await api("post", `/projects/${project.id}/labels`, { name: "payments" });
    await api("post", `/projects/${project.id}/labels`, { name: "unused" });
    const milestone = await api("post", `/projects/${project.id}/milestones`, { title: "v2.0" });
    await api("put", `/projects/${project.id}/merge_requests/${gift.iid}/labels`, { labels: ["payments"] });
    await api("put", `/projects/${project.id}/merge_requests/${gift.iid}`, { milestone_id: milestone.id });

    const rows = page.locator(".mr-row");
    await page.goto(`${web}/-/merge_requests`);
    await expect(rows).toHaveCount(2);
    const pick = async (name: string, option: string) => {
      await page.getByRole("combobox", { name }).click();
      await page.getByRole("option", { name: option, exact: true }).click();
    };
    await pick("Label", "payments");
    await expect(rows).toHaveCount(1);
    await expect(rows.first()).toContainText("Pay with a gift card");
    await expect(page.getByRole("navigation", { name: "State" }).getByRole("button", { name: /^Open/ })).toContainText("1");
    await pick("Label", "unused");
    await expect(page.getByText("No merge request matches.")).toBeVisible();
    await pick("Label", "Any label");
    await pick("Milestone", "No milestone");
    await expect(rows).toHaveCount(1);
    await expect(rows.first()).toContainText("Refund twice");
    await pick("Milestone", "v2.0");
    await expect(rows.first()).toContainText("Pay with a gift card");
    // the filter is in the address; a label in a row filters by it too
    await expect(page).toHaveURL(/milestone=v2\.0/);
    await page.goto(`${web}/-/merge_requests`);
    await rows.filter({ hasText: "Pay with a gift card" }).locator(".label-chip", { hasText: "payments" }).click();
    await expect(page).toHaveURL(/label=payments/);
    await expect(rows).toHaveCount(1);
    // so is its state: a reload keeps the tab
    const all = page.getByRole("navigation", { name: "State" }).getByRole("button", { name: /^All/ });
    await all.click();
    await expect(page).toHaveURL(/label=payments.*state=all/);
    await page.reload();
    await expect(all).toHaveAttribute("aria-pressed", "true");
    await expect(rows).toHaveCount(1);
  } finally {
    await remove();
  }
});

test("a row's labels keep to one line: those that fit, then how many more", async ({ page }) => {
  const { project, web, api, remove } = await freshProject(page, "many-labels", { "README.md": "# Labels\n" });
  try {
    const names = Array.from({ length: 12 }, (_, i) => `part number ${String(i + 1).padStart(2, "0")}`);
    for (const name of [...names, "bug"]) await api("post", `/projects/${project.id}/labels`, { name });
    await api("post", `/projects/${project.id}/issues`, { title: "Sorted by a robot", labels: names });
    await api("post", `/projects/${project.id}/issues`, { title: "Sorted by hand", labels: ["bug", names[0]] });
    await page.goto(`${web}/-/issues`);
    const many = page.locator(".issue-row", { hasText: "Sorted by a robot" }).locator(".label-list");
    const few = page.locator(".issue-row", { hasText: "Sorted by hand" }).locator(".label-list");
    const more = many.locator(".more-count");
    await expect(more).toBeVisible();
    const line = async () => {
      const shown = await many.locator(".label-chip").count();
      expect(shown).toBeGreaterThan(0);
      await expect(more.locator("[aria-hidden]")).toHaveText(`+${12 - shown}`);
      // the names left out, one a line, when the counter is pointed at
      expect((await more.getAttribute("title"))!.split("\n")).toEqual(names.slice(shown));
      expect((await many.boundingBox())!.height).toBeLessThan(24);
      return shown;
    };
    const wide = await line();
    await expect(few.locator(".label-chip")).toHaveCount(2);
    await expect(few.locator(".more-count")).toHaveCount(0);
    // in a narrower window, fewer; in the first one again, as many as before
    const size = page.viewportSize()!;
    await page.setViewportSize({ width: Math.round(size.width * 0.7), height: size.height });
    await expect.poll(() => many.locator(".label-chip").count()).toBeLessThan(wide);
    await line();
    await page.setViewportSize(size);
    await expect(many.locator(".label-chip")).toHaveCount(wide);
    // the issue itself shows them all
    await page.getByRole("link", { name: "Sorted by a robot" }).click();
    await expect(page.getByRole("complementary", { name: "Issue details" }).locator(".label-chip")).toHaveCount(12);
  } finally {
    await remove();
  }
});

test("a list keeps its rows until the next one is here, and its next page starts at the top", async ({ page }) => {
  const { project, web, api, remove } = await freshProject(page, "lists-stay", { "README.md": "# Lists\n" });
  try {
    for (let i = 1; i <= 52; i++) await api("post", `/projects/${project.id}/issues`, { title: i === 52 ? "Slow start" : `Issue ${i}` });
    for (const branch of ["gift-cards", "refunds"]) {
      await api("post", `/projects/${project.id}/repository/commits`, { branch, start_branch: "main", commit_message: `Start ${branch}`, actions: [{ action: "create", file_path: `${branch}.md`, content: "x\n" }] });
      await api("post", `/projects/${project.id}/merge_requests`, { source_branch: branch, title: `Work on ${branch}` });
    }
    // the answers of a list wait to be let through
    let hold = false;
    const held: (() => void)[] = [];
    const letThrough = () => {
      hold = false;
      held.splice(0).forEach((go) => go());
    };
    await page.route(/\/api\/v1\/projects\/\d+\/(issues|merge_requests)(_by_turn|_count)?\?/, async (route) => {
      if (hold) await new Promise<void>((go) => held.push(go));
      await route.continue();
    });

    // searched: the merge requests shown stay, and what they are is not said ahead of them
    await page.goto(`${web}/-/merge_requests`);
    const mrs = page.locator(".mr-row");
    await expect(mrs).toHaveCount(2);
    hold = true;
    await page.getByRole("searchbox", { name: "Filter by title or branch" }).fill("nothing like it");
    await expect.poll(() => held.length).toBeGreaterThan(0);
    await expect(mrs).toHaveCount(2);
    // once that lasts, a line says the next ones are on their way
    await expect(page.locator("main").getByRole("progressbar", { name: "Loading…" })).toHaveCSS("opacity", "1");
    letThrough();
    await expect(page.getByText("No merge request matches “nothing like it”.")).toBeVisible();
    hold = true;
    await page.getByRole("searchbox", { name: "Filter by title or branch" }).fill("refunds");
    await expect.poll(() => held.length).toBeGreaterThan(0);
    await expect(page.getByText("No merge request matches “nothing like it”.")).toBeVisible();
    letThrough();
    await expect(mrs).toHaveCount(1);

    // the next page: the one read stays, its buttons waiting, then it starts at its top. The first ten of a group
    // lead to all of it
    await page.goto(`${web}/-/issues`);
    const issues = page.locator(".issue-row");
    await expect(issues).toHaveCount(10);
    await page.getByRole("link", { name: "See all 52" }).click();
    await expect(issues).toHaveCount(50);
    const next = page.getByRole("button", { name: "Next" });
    await next.scrollIntoViewIfNeeded();
    hold = true;
    await next.click();
    await expect(next).toBeDisabled();
    await expect(issues).toHaveCount(50);
    await expect(page.getByText("Page 1")).toBeVisible();
    letThrough();
    await expect(issues).toHaveCount(2);
    await expect(page.getByText("Page 2")).toBeVisible();
    expect(await page.evaluate(() => window.scrollY)).toBe(0);
  } finally {
    await remove();
  }
});
