import type { Page } from "@playwright/test";
import { ADMIN, at, colleague, expect, freshProject, isMobile, test } from "./fixtures";

// Whose turn it is: the lists of merge requests and of issues sorted by it, the board, and the one card of a merge
// request's or an issue's page that says the steps left. Which turn it is, and what each issue got to, is the server's
// (crates/forgust-server/tests/m3_merge_requests.rs); here, what the pages make of it.

type Call = Awaited<ReturnType<typeof colleague>>["api"];

/** A branch from `main` with one commit, and its merge request. */
async function opened(api: Call, project: { id: number }, branch: string, title: string, more: object = {}): Promise<number> {
  await api("post", `/projects/${project.id}/repository/commits`, { branch, start_branch: "main", commit_message: title, actions: [{ action: "create", file_path: `${branch}.md`, content: "x\n" }] });
  return (await api("post", `/projects/${project.id}/merge_requests`, { source_branch: branch, title, ...more })).iid;
}

const group = (page: Page, name: string) => page.getByRole("region", { name: new RegExp(`^${name} \\d+$`) });

test("the open merge requests are sorted by whose turn it is; one is merged from the list", async ({ page, browser }) => {
  const { project, web, api, remove } = await freshProject(page, "turns", { "README.md": "# Turns\n" }, { visibility: "public" });
  const ann = await colleague(page, project, "ann");
  try {
    const me = (await api("get", "/session")).user.id;
    await opened(ann.api, project, "gift", "Pay with a gift card", { reviewer_ids: [me] });
    const refund = await opened(api, project, "refund", "Refund twice");
    await opened(api, project, "stock", "Hold the stock", { reviewer_ids: [ann.id] });
    await opened(api, project, "tax", "Taxes by country", { draft: true });

    await page.goto(`${web}/-/merge_requests`);
    const yours = group(page, "Waiting for you").locator(".mr-row");
    await expect(yours).toHaveCount(2);
    // why it is theirs, and the button that does it
    const gift = yours.filter({ hasText: "Pay with a gift card" });
    await expect(gift).toContainText(`${ann.username} asks for your review`);
    await expect(gift.getByRole("link", { name: "Review", exact: true })).toHaveAttribute("href", /\/merge_requests\/\d+\/diffs$/);
    // what waits for others says for what, without a button
    const others = group(page, "Waiting for others").locator(".mr-row");
    await expect(others).toHaveCount(1);
    await expect(others).toContainText("Hold the stock");
    await expect(others.locator(".turn-next")).toHaveText(`Waits for ${ann.username}'s review`);
    await expect(group(page, "Drafts").locator(".mr-row")).toContainText("Taxes by country");

    // merged where it is listed: asked first, then said at its place, which nothing takes away
    const mine = yours.filter({ hasText: "Refund twice" });
    await mine.getByRole("button", { name: "Merge" }).click();
    const asks = page.getByRole("alertdialog");
    await expect(asks).toContainText("Merge “Refund twice” into main?");
    await expect(asks).toContainText("Adds a merge commit, keeps the branch");
    await asks.getByRole("button", { name: "Merge" }).click();
    await expect(page.locator(".toast.ok")).toContainText("Merged into main");
    await expect(mine.locator(".turn-next")).toHaveText("Merged");
    await expect(yours).toHaveCount(2);
    expect((await api("get", `/projects/${project.id}/merge_requests/${refund}`)).state).toBe("merged");
    await page.reload();
    await expect(yours).toHaveCount(1);
    await expect(yours).toContainText("Pay with a gift card");

    // signed out, nothing waits for the reader: what is open, and what each waits for
    const visitor = await (await browser.newContext({ storageState: { cookies: [], origins: [] } })).newPage();
    await visitor.goto(`${web}/-/merge_requests`);
    await expect(group(visitor, "In progress").locator(".mr-row")).toHaveCount(2);
    await expect(group(visitor, "Drafts").locator(".mr-row")).toHaveCount(1);
    await expect(visitor.locator(".mr-row .btn")).toHaveCount(0);
    await visitor.context().close();
  } finally {
    await remove();
    await ann.remove();
  }
});

test("an issue: taken from the list, its branch, its merge request, then the board follows it by itself", async ({ page }) => {
  test.slow();
  const { project, web, api, remove } = await freshProject(page, "issue-turns", { "README.md": "# Issues\n" });
  try {
    // a project that releases: what is merged is not out yet
    await api("post", `/projects/${project.id}/releases`, { tag_name: "v0", ref: "main", name: "Zero" });
    const { iid } = await api("post", `/projects/${project.id}/issues`, { title: "The cart forgets" });
    await api("post", `/projects/${project.id}/issues`, { title: "The total is off" });

    await page.goto(`${web}/-/issues`);
    const nobody = group(page, "Nobody on it yet").locator(".issue-row");
    await expect(nobody).toHaveCount(2);
    const row = page.locator(".issue-row", { hasText: "The cart forgets" });
    await row.getByRole("button", { name: "Take it" }).click();
    await expect(page.locator(".toast.ok")).toContainText(`#${iid} is yours`);
    // at its place, with what comes next
    await expect(nobody).toHaveCount(2);
    await row.getByRole("button", { name: "Create a branch" }).click();
    const window = page.getByRole("dialog", { name: "Create a branch" });
    const branch = `${iid}-the-cart-forgets`;
    await expect(window.getByLabel("Name")).toHaveValue(branch);
    await window.getByRole("button", { name: "Create branch" }).click();
    await expect(window).toContainText(`git switch ${branch}`);
    await window.getByRole("button", { name: "Done" }).click();
    await expect(row.getByRole("link", { name: branch })).toBeVisible();

    // a commit on it, and its merge request is there to open: its title and what it closes are written
    await api("post", `/projects/${project.id}/repository/commits`, { branch, commit_message: "Remember the cart", actions: [{ action: "create", file_path: "cart.md", content: "x\n" }] });
    await row.getByRole("link", { name: "Open a merge request" }).click({ timeout: 15_000 });
    await expect(page.getByLabel("Title")).toHaveValue("The cart forgets");
    await expect(page.getByRole("textbox", { name: "Description" })).toHaveValue(`Closes #${iid}`);
    await page.getByRole("button", { name: "Create merge request" }).click();
    await at(page, new RegExp(`^${web}/-/merge_requests/\\d+$`));
    const mr = Number(page.url().split("/").pop());

    // its page says how far it got, step by step
    await page.goto(`${web}/-/issues/${iid}`);
    const card = page.getByRole("region", { name: "How far it got" });
    await expect(card.getByRole("heading")).toHaveText("In review");
    await expect(card.locator(".path-step")).toContainText(["You are on it", `!${mr}`, "main", "next release"]);

    // the board, a tab of the list: nobody moves a card
    await page.goto(`${web}/-/issues`);
    await page.getByRole("radio", { name: "Board" }).click();
    await expect(page).toHaveURL(/view=board$/);
    const column = (name: string) => group(page, name).getByRole("article");
    await expect(column("Nobody on it yet")).toHaveText([/The total is off/]);
    await expect(column("In review")).toHaveText([/The cart forgets/]);
    await expect(column("Merged")).toHaveCount(0);
    await api("post", `/projects/${project.id}/merge_requests/${mr}/merge`, { method: "merge" });
    await expect(column("Merged")).toHaveText([/The cart forgets/], { timeout: 15_000 });
    await expect(group(page, "Merged")).toContainText("not released yet");
    await expect(column("In review")).toHaveCount(0);
    // no wider than its window, a column under the other on a phone
    expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(0);
    if (isMobile(page)) {
      const y = async (name: string) => (await group(page, name).boundingBox())!.y;
      expect(await y("Nobody on it yet")).toBeLessThan(await y("In progress"));
    }

    // chosen once, it is what the issues open on, until the list is chosen again
    await page.goto(`${web}/-/issues`);
    await expect(column("Merged")).toHaveCount(1);
    await api("post", `/projects/${project.id}/releases`, { tag_name: "v1", ref: "main", name: "One" });
    await page.reload();
    await expect(column("Nobody on it yet")).toHaveCount(1);
    await expect(column("Merged")).toHaveCount(0);
    await page.getByRole("radio", { name: "List" }).click();
    await expect(page.locator(".issue-row")).toHaveText([/The total is off/]);
    await page.goto(`${web}/-/issues/${iid}`);
    await expect(card.getByRole("heading")).toHaveText("Released in v1");
  } finally {
    await remove();
  }
});

test("an issue taken stays where it is listed; one that somebody else took meanwhile stays theirs", async ({ page }) => {
  const { project, web, api, remove } = await freshProject(page, "taken", { "README.md": "# Taken\n" });
  const ann = await colleague(page, project, "ann");
  try {
    const issue = async (title: string): Promise<number> => (await api("post", `/projects/${project.id}/issues`, { title })).iid;
    const total = await issue("The total is off");
    await issue("The cart forgets");
    // a group alone, page by page, as a long one is read
    await page.goto(`${web}/-/issues?search=the&show=nobody`);
    const rows = page.locator(".issue-row");
    const row = (title: string) => rows.filter({ hasText: title });
    await expect(rows).toHaveText([/The cart forgets/, /The total is off/]);
    await ann.api("put", `/projects/${project.id}/issues/${total}`, { assignee_ids: [ann.id] });
    await row("The total is off").getByRole("button", { name: "Take it" }).click();
    await expect(page.locator(".toast.error")).toContainText(`#${total} is already assigned to ${ann.username}`);
    await expect(row("The total is off").locator(".turn-next")).toHaveText("No merge request yet");
    expect((await api("get", `/projects/${project.id}/issues/${total}`)).assignees.map((a: { id: number }) => a.id)).toEqual([ann.id]);
    // mine, with what comes next: neither left its place
    await row("The cart forgets").getByRole("button", { name: "Take it" }).click();
    await expect(row("The cart forgets").getByRole("button", { name: "Create a branch" })).toBeVisible();
    await expect(rows).toHaveText([/The cart forgets/, /The total is off/]);
    // back to all of them, what is searched is still
    await page.getByRole("link", { name: "All open issues" }).click();
    await expect(page).toHaveURL(/\/issues\?search=the$/);
    await expect(group(page, "Waiting for you").locator(".issue-row")).toHaveText([/The cart forgets/]);
    await expect(group(page, "Waiting for others").locator(".issue-row")).toHaveText([/The total is off/]);
  } finally {
    await remove();
    await ann.remove();
  }
});

test("a merge request says what is new since the last visit, folds what is settled, and is answered at the end of its changes", async ({ page }) => {
  const { project, web, remove } = await freshProject(page, "news", { "README.md": "# News\n" });
  const ann = await colleague(page, project, "ann");
  try {
    const iid = await opened(ann.api, project, "gift", "Pay with a gift card");
    const path = `/projects/${project.id}/merge_requests/${iid}`;
    await ann.api("post", `${path}/notes`, { body: "Seen the day before" });
    // read then by this browser, which has not looked at it since
    await page.goto(web);
    const { created_at: read } = (await ann.api("get", `${path}/notes`)).at(-1);
    await page.evaluate(({ key, seen }) => localStorage.setItem(key, JSON.stringify(seen)), { key: `forgust.activity.seen.${project.id}`, seen: { [`!${iid}`]: { now: { head: read, at: Date.now() - 86_400_000 } } } });
    await ann.api("post", `${path}/notes`, { body: "And this since" });

    await page.goto(`${web}/-/merge_requests/${iid}`);
    const activity = page.getByRole("region", { name: "Activity" });
    const line = activity.getByText("1 update since your last visit");
    await expect(line).toBeVisible();
    // above what came, under what was read
    const y = async (what: ReturnType<typeof activity.getByText>) => (await what.boundingBox())!.y;
    const [newest, before] = [activity.getByText("And this since"), activity.getByText("Seen the day before")];
    expect(Math.abs((await y(newest)) - (await y(line)))).toBeLessThan(Math.abs((await y(before)) - (await y(line))));
    // the same visit goes on: a reload keeps it, what one writes is not new
    await page.locator(".composer textarea").fill("Thanks");
    await page.getByRole("button", { name: "Comment", exact: true }).click();
    await expect(activity.getByText("Thanks")).toBeVisible();
    await page.reload();
    await expect(line).toBeVisible();

    // a thread on the code: settled while it is read, it stays as it is; then it is a line, which opens it again
    await ann.api("post", `${path}/notes`, { body: "Is this enough?", position: { version: 1, old_path: "gift.md", new_path: "gift.md", new_line: 1 } });
    await page.reload();
    const thread = activity.locator(".thread.boxed", { hasText: "Is this enough?" });
    await thread.getByRole("button", { name: "Resolve thread" }).click();
    await expect(thread.getByRole("button", { name: "Unresolve" })).toBeVisible();
    await page.reload();
    const settled = activity.getByRole("button", { name: /^Resolved .*Is this enough\?/ });
    await expect(settled).toBeVisible();
    await expect(thread).toHaveCount(0);
    await settled.click();
    await expect(thread.getByRole("button", { name: "Unresolve" })).toBeVisible();

    await page.goto(`${web}/-/merge_requests/${iid}/diffs`);
    const end = page.getByRole("region", { name: "Your review" });
    await expect(end).toContainText("That was its only file");
    // answered where one has read
    await end.getByRole("button", { name: "Approve" }).click();
    await expect(end).toContainText("You approved it");
    await expect(end.getByRole("button", { name: "Revoke" })).toBeVisible();
    await page.goto(`${web}/-/merge_requests/${iid}`);
    const card = page.getByRole("region", { name: "Merge readiness" });
    await expect(card).toContainText("Approved by you");
    // a step that is not the next one is a line, and says all of itself on a click
    await expect(card.locator(".path-people")).toHaveCount(0);
    await card.getByRole("button", { name: "Reviewers" }).click();
    await expect(card.locator(".path-people li")).toHaveText([/^RYou\s*approved$/]);
  } finally {
    await remove();
    await ann.remove();
  }
});
