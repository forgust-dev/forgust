import { test, expect, freshProject } from "./fixtures";

test("an issue's comment takes replies, and its activity shows its comments or its history alone", async ({ page }) => {
  const { project, web, api, remove } = await freshProject(page, "threads", { "README.md": "# Threads\n" });
  try {
    const issue = await api("post", `/projects/${project.id}/issues`, { title: "Crash on start" });
    const notes = `/projects/${project.id}/issues/${issue.iid}/notes`;
    await api("post", notes, { body: "It crashes on start" });
    await page.goto(`${web}/-/issues/${issue.iid}`);
    const thread = () => page.locator(".thread", { hasText: "It crashes on start" });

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
