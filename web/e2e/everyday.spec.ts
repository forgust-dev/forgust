import type { Page } from "@playwright/test";
import { test, expect, P, ADMIN, at, colleague, csrfHeaders, freshProject, isMobile, still } from "./fixtures";

const MR = `${P}/-/merge_requests`;

/** The steps to its merge. */
const card = (page: Page) => page.getByRole("region", { name: "Merge readiness" });

async function details(page: Page) {
  const aside = page.getByRole("complementary", { name: "Merge request details" });
  await expect(aside).toBeVisible();
  return aside;
}

/** PUT on the API as the signed-in admin (CSRF token from the session). */
async function apiPut(page: Page, path: string, data: unknown) {
  const r = await page.request.put(`/api/v1${path}`, { data, headers: await csrfHeaders(page) });
  expect(r.ok(), await r.text()).toBe(true);
}

/** A merge request somebody else opened, in a project of its own: the signed-in admin may be
 *  asked to review it (nobody reviews their own). `remove` takes the project and its author away. */
async function othersMergeRequest(page: Page, prefix: string) {
  const fresh = await freshProject(page, prefix, { "README.md": "# Review\n" });
  const { project } = fresh;
  const ann = await colleague(page, project, "ann");
  const remove = async () => {
    await fresh.remove();
    await ann.remove();
  };
  try {
    await ann.api("post", `/projects/${project.id}/repository/commits`, { branch: "fix-total", start_branch: "main", commit_message: "Fix the total", actions: [{ action: "create", file_path: "total.txt", content: "x\n" }] });
    const mr = await ann.api("post", `/projects/${project.id}/merge_requests`, { source_branch: "fix-total", title: "Fix the total" });
    return { ...fresh, mr, author: ann.username, remove };
  } catch (e) {
    await remove();
    throw e;
  }
}

test("assign from the sidebar", async ({ page }) => {
  const project = await (await page.request.get(`/api/v1/resolve?path=${P.slice(1)}`)).json();
  await apiPut(page, `/projects/${project.id}/merge_requests/1`, { assignee_ids: [] });
  await page.goto(`${MR}/1`);
  const aside = await details(page);
  const assignees = aside.locator(".fact", { hasText: "Assignees" });
  await assignees.getByRole("button", { name: "Assign" }).click();
  await page.getByRole("option", { name: /root/ }).click();
  await expect(assignees.locator(".person")).toContainText("root");
  await page.keyboard.press("Escape");
  // clicking again unassigns
  await assignees.getByRole("button", { name: "Edit" }).click();
  await page.getByRole("option", { name: /root/ }).click();
  await expect(assignees).toContainText("None");
  await expect(assignees.getByRole("button", { name: "Assign" })).toBeVisible();
  await page.keyboard.press("Escape");
});

test("ask for a review from the steps to the merge, of anybody but the author", async ({ page }) => {
  const { project, web, mr, author, remove } = await othersMergeRequest(page, "ask-review");
  const { username: other, remove: removeOther } = await colleague(page, project, "bea");
  try {
    await page.goto(`${web}/-/merge_requests/${mr.iid}`);
    // Developers do not merge into main: whoever wrote it has to ask somebody, and anybody can do it for them
    await expect(card(page).getByRole("heading")).toHaveText("No reviewer yet");
    await expect(card(page)).toContainText(`It is ${author}'s turn`);
    await card(page).getByRole("button", { name: "Ask for a review" }).click();
    // who opened it never approves it: not offered
    const option = (name: string) => page.getByRole("option", { name: new RegExp(name) });
    await expect(option(ADMIN)).toBeVisible();
    await expect(option(author)).toHaveCount(0);
    // several are chosen one after the other: the list stays, and nothing moves under it
    const list = page.locator(".popover");
    await still(list);
    const box = await list.boundingBox();
    for (const name of [ADMIN, other]) {
      await option(name).click();
      await expect(option(name)).toHaveAttribute("aria-selected", "true");
    }
    expect(await list.boundingBox()).toEqual(box);
    await expect(card(page).getByRole("heading")).toHaveText("No reviewer yet");
    await page.keyboard.press("Escape");
    // it is now their turn: the step is open, with its two answers
    await expect(card(page).getByRole("heading")).toHaveText("Waiting for your review");
    await expect(card(page).locator(".path-people li")).toHaveText([/You\s*were asked just now/, new RegExp(`${other}\\s*was asked just now`)]);
    await expect(card(page).getByRole("button", { name: "Request changes" })).toBeVisible();
    await card(page).getByRole("button", { name: "Approve" }).click();
    await expect(card(page).getByRole("heading")).toHaveText(`Waits for ${other}'s review`);
  } finally {
    await remove();
    await removeOther();
  }
});

/** !2 on !1 (the review tests close and reopen !1, which takes the stack apart). */
async function restack(page: Page) {
  const csrf = await csrfHeaders(page);
  const project = await (await page.request.get(`/api/v1/resolve?path=${P.slice(1)}`)).json();
  const path = `/api/v1/projects/${project.id}/merge_requests`;
  for (const iid of [1, 2]) {
    const m = await (await page.request.get(`${path}/${iid}`)).json();
    if (m.state === "closed") await page.request.post(`${path}/${iid}/reopen`, { headers: csrf });
  }
  const two = await (await page.request.get(`${path}/2`)).json();
  if (!two.stack) {
    const r = await page.request.put(`${path}/2/stack`, { data: { on_iid: 1 }, headers: csrf });
    expect(r.ok(), await r.text()).toBe(true);
  }
}

test("the stack map shows both layers and what merges next", async ({ page }) => {
  await restack(page);
  await page.goto(`${MR}/2`);
  const map = page.getByRole("region", { name: "Stack" });
  await expect(map).toContainText("layer 2 of 2");
  await expect(map.locator("li")).toHaveCount(2);
  await expect(map.locator("li.current")).toContainText("Checkout page");
  await expect(map.locator("li", { hasText: "Checkout with discounts" })).toContainText("Merges next");
  // the upper layer cannot merge before the one below
  await expect(card(page)).toContainText("!1 merges first: a stack merges from the bottom up");
  await map.locator("li", { hasText: "Checkout with discounts" }).getByRole("link").click();
  await expect(page.getByRole("region", { name: "Stack" })).toContainText("layer 1 of 2");
  if (!isMobile(page)) {
    await page.goto(MR);
    await expect(page.locator(".mr-row", { hasText: "Checkout page" }).locator(".stack-chip")).toHaveText("2/2");
  }
});

test("your work lists your merge requests; projects moved to their own page", async ({ page }) => {
  await page.goto("/");
  await expect(page.getByRole("heading", { name: "Home", exact: true })).toBeVisible();
  const yours = page.locator("section", { has: page.getByRole("heading", { name: "Your merge requests" }) });
  await expect(yours.locator(".item", { hasText: "Checkout with discounts" })).toContainText("opened by you");
  await expect(yours.getByRole("link", { name: "Checkout with discounts" })).toBeVisible();
  await yours.getByRole("link", { name: "Checkout with discounts" }).click();
  await expect(page.getByRole("heading", { name: "Checkout with discounts" })).toBeVisible();
  // a draft says so from the start: how far it is from its merge may come later, or never
  await page.route("**/merge_status", () => {});
  await page.route("**/api/v1/user/work", async (route) => {
    const response = await route.fetch();
    const work = await response.json();
    for (const m of work.your_merge_requests) m.draft = m.title === "Checkout with discounts";
    await route.fulfill({ response, json: work });
  });
  await page.goto("/");
  await expect(yours.locator(".item", { hasText: "Checkout with discounts" }).getByText("Draft").filter({ visible: true })).toHaveCount(1);
  await page.unrouteAll({ behavior: "ignoreErrors" });
  await page.goto("/dashboard/projects");
  await expect(page.getByRole("heading", { name: "Projects", exact: true })).toBeVisible();
});

test("your projects fill their rows, whatever the width", async ({ page }) => {
  await page.route(/\/api\/v1\/user\/projects\?/, async (route) => {
    const [one] = await (await route.fetch()).json();
    await route.fulfill({ json: Array.from({ length: 10 }, (_, i) => ({ ...one, id: 90_000 + i, name: `Project ${i + 1}` })) });
  });
  await page.goto("/");
  // how many cards each row holds
  const rows = () =>
    page.locator(".project-card").evaluateAll((cards) => {
      const tops = cards.filter((c) => c.checkVisibility()).map((c) => Math.round(c.getBoundingClientRect().top));
      return [...new Set(tops)].map((top) => tops.filter((t) => t === top).length);
    });
  await expect.poll(rows).toEqual(isMobile(page) ? [2, 2, 2] : [3, 3]);
  await expect(page.getByRole("link", { name: "All 10 projects" })).toBeVisible();
  // whoever has no instance's card beside them has four in a row
  if (isMobile(page)) return;
  await page.route("**/api/v1/session", async (route) => {
    const session = await (await route.fetch()).json();
    await route.fulfill({ json: { ...session, user: { ...session.user, is_admin: false } } });
  });
  await page.reload();
  await expect.poll(rows).toEqual([4, 4]);
});

test("your work keeps review requests you already reviewed apart from those waiting", async ({ page }) => {
  const { project, api, mr, remove } = await othersMergeRequest(page, "reviewed");
  const path = `/projects/${project.id}/merge_requests/${mr.iid}`;
  const section = (name: string) => page.locator("section", { has: page.getByRole("heading", { name }) });
  try {
    // asked: the request waits for the admin
    const me = await api("get", `/users/${ADMIN}`);
    await api("put", path, { reviewer_ids: [me.id] });
    await page.goto("/");
    await expect(section("Waiting for your review").getByRole("link", { name: "Fix the total" })).toBeVisible();
    // a comment marks it reviewed: it moves to its own section, out of the count
    await api("post", `${path}/notes`, { body: "Looked at it." });
    await page.goto("/");
    await expect(section("Reviewed by you").getByRole("link", { name: "Fix the total" })).toBeVisible();
    await expect(section("Waiting for your review").getByRole("link", { name: "Fix the total" })).toHaveCount(0);
  } finally {
    await remove();
  }
});

test("a comment given as a reviewer takes the menu's \"to review\" note down at once", async ({ page }) => {
  test.skip(isMobile(page), "a note is a dot there; the desktop run covers it");
  const { project, web, api, mr, remove } = await othersMergeRequest(page, "to-review");
  const entry = page.locator(".sidebar .side-link", { hasText: "Merge requests" });
  try {
    const me = await api("get", `/users/${ADMIN}`);
    await api("put", `/projects/${project.id}/merge_requests/${mr.iid}`, { reviewer_ids: [me.id] });
    await page.goto(`${web}/-/merge_requests/${mr.iid}`);
    await expect(entry).toContainText("1 to review");
    const posted = page.waitForResponse((r) => r.request().method() === "POST" && new RegExp(`/merge_requests/${mr.iid}/notes$`).test(r.url()));
    await page.getByRole("textbox", { name: /comment/i }).last().fill("Looked at it.");
    await page.getByRole("button", { name: "Comment", exact: true }).click();
    await posted;
    // the comment is the admin's review: nothing waits any more, without leaving the page
    await expect(entry).not.toContainText("to review");
  } finally {
    await remove();
  }
});

test("a comment being written stays when a first pipeline starts", async ({ page }) => {
  const { project, web, api, remove } = await freshProject(page, "first-pipeline", { "README.md": "# First\n" });
  try {
    const commit = (file_path: string, content: string, start_branch?: string) =>
      api("post", `/projects/${project.id}/repository/commits`, { branch: "feature", start_branch, commit_message: `Add ${file_path}`, actions: [{ action: "create", file_path, content }] });
    await commit("feature.txt", "x\n", "main");
    const mr = await api("post", `/projects/${project.id}/merge_requests`, { source_branch: "feature", title: "A feature" });
    await page.goto(`${web}/-/merge_requests/${mr.iid}`);
    const comment = page.getByRole("textbox", { name: "Comment" });
    await comment.fill("Still writing this");
    await commit(".forgust/workflows/ci.yml", "on: push\njobs:\n  test:\n    image: alpine\n    script: x\n");
    // the page waits for what it shows of the pipeline, and takes nothing away meanwhile
    await expect(card(page)).toContainText(/Pipeline #\d+/);
    await expect(comment).toHaveValue("Still writing this");
  } finally {
    await remove();
  }
});

test("references in a comment preview link to what they name", async ({ page }) => {
  await page.goto(`${MR}/2`);
  const box = page.getByRole("textbox", { name: /comment/i }).last();
  await box.fill("Builds on !1, cc @root");
  await page.getByRole("tab", { name: "Preview" }).last().click();
  const preview = page.locator(".markdown", { hasText: "Builds on" }).last();
  const mr = preview.locator("a.ref-mr");
  await expect(mr).toHaveAttribute("href", `${P}/-/merge_requests/1`);
  // as wide as "!1": no gap before the comma
  expect((await mr.boundingBox())!.width).toBeLessThan(40);
  await expect(preview.locator("a.user-mention")).toHaveText("@root");

  // a description's preview reads as its page will, not as the label above it
  await page.goto(`${P}/-/issues/new`);
  await page.getByRole("textbox", { name: "Description" }).fill("Builds on !1");
  await page.getByRole("tab", { name: "Preview", exact: true }).click();
  await expect(page.locator(".md-preview", { hasText: "Builds on" })).toHaveCSS("font-weight", "400");
  await expect(page.locator(".md-preview", { hasText: "Builds on" })).toHaveCSS("font-size", "14px");
});

test("a user's page shows the contribution calendar and recent activity", async ({ page }) => {
  // an event of its own, newest in the list whatever ran before
  const { project, api, remove } = await freshProject(page, "activity", { "README.md": "# Activity\n" });
  const title = `Activity check ${Date.now() % 1_000_000}`;
  await api("post", `/projects/${project.id}/issues`, { title });
  try {
    await page.goto(`/${ADMIN}`);
    const cal = page.getByRole("grid", { name: "Contributions per day" });
    await expect(cal).toBeVisible();
    await expect(page.locator(".contrib-caption")).toContainText(/[1-9]\d* contributions? in the last year/);
    await expect(cal.locator(".contrib-cell.l0, .contrib-cell.l1, .contrib-cell.l2, .contrib-cell.l3, .contrib-cell.l4").first()).toBeVisible();
    await expect(page.locator(".contrib-cell:not(.l0):not(.future)").first()).toBeAttached();
    const row = page.locator(".user-activity .tl-row", { has: page.getByRole("link", { name: title }) });
    await expect(row).toContainText("opened");
  } finally {
    await remove();
  }
});

test("set auto-merge while the pipeline runs, then cancel it", async ({ page }) => {
  await page.goto(`${MR}/1`);
  const auto = card(page).getByRole("switch", { name: "Merge automatically once ready" });
  await expect(auto).toHaveAttribute("aria-checked", "false");
  await auto.click();
  await expect(page.locator(".toast.ok").last()).toContainText("auto-merge");
  await expect(auto).toHaveAttribute("aria-checked", "true");
  await expect(card(page)).toContainText(`Set by ${ADMIN}`);
  await auto.click();
  await expect(auto).toHaveAttribute("aria-checked", "false");
  await expect(card(page)).not.toContainText("Set by");
});

test("a branch its target moved ahead of says so beside Rebase, which brings it up to date", async ({ page }) => {
  const { project, web, api, remove } = await freshProject(page, "rebase", { "README.md": "# Rebase\n" });
  try {
    const commit = (branch: string, file_path: string, start_branch?: string) =>
      api("post", `/projects/${project.id}/repository/commits`, { branch, start_branch, commit_message: `Add ${file_path}`, actions: [{ action: "create", file_path, content: "x\n" }] });
    await commit("feature", "feature.txt", "main");
    const mr = await api("post", `/projects/${project.id}/merge_requests`, { source_branch: "feature", title: "A feature" });
    const conflicts = card(page).locator(".path-step", { hasText: "No conflicts with main" });
    // main is where the branch left it: nothing to rebase
    await page.goto(`${web}/-/merge_requests/${mr.iid}`);
    await expect(conflicts).toBeVisible();
    await expect(page.getByRole("button", { name: "Rebase", exact: true })).toHaveCount(0);

    await commit("main", "other.txt");
    await page.reload();
    const behind = card(page).locator(".path-says", { hasText: "main has newer commits" });
    await expect(behind).toBeVisible();
    // still ready, and the conflicts' own line has nothing to press
    await expect(card(page).getByRole("heading")).toHaveText("Ready to merge");
    await expect(conflicts.getByRole("button")).toHaveCount(0);
    await behind.getByRole("button", { name: "Rebase" }).click();
    await expect(page.locator(".toast.ok").last()).toContainText("Rebased onto main");
    await expect(behind).toHaveCount(0);
  } finally {
    await remove();
  }
});

test("usernames and the user menu lead to profiles", async ({ page }) => {
  // an author's name on a merge request
  await page.goto(`${MR}/1`);
  await page.locator(".mr-status").getByRole("link", { name: "root" }).click();
  await expect(page.getByRole("heading", { name: "root", level: 1 })).toBeVisible();
  await expect(page.locator(".profile-sub")).toContainText("@root");
  await expect(page.getByRole("link", { name: "Edit profile" })).toBeVisible();
  await expect(page.locator(".contrib")).toBeVisible();
  // "Your profile" in the user menu (the name above it is not a link)
  await page.goto("/explore");
  await page.locator(".avatar-btn").click();
  await page.getByRole("menuitem", { name: "Your profile" }).click();
  await expect(page.locator(".profile-sub")).toContainText("@root");
  await page.locator(".avatar-btn").click();
  await page.getByRole("menuitem", { name: "Settings" }).click();
  await expect(page).toHaveURL(/\/profile$/);
});

test("@ and ! suggest people and merge requests while typing", async ({ page }) => {
  await page.goto(`${MR}/2`);
  const box = page.getByRole("textbox", { name: /comment/i }).last();
  await box.click();
  await box.pressSequentially("cc @ro");
  const list = page.getByRole("listbox", { name: "Suggestions" });
  await expect(list.getByRole("option", { name: /root/ })).toBeVisible();
  await page.keyboard.press("Enter");
  await expect(box).toHaveValue("cc @root ");
  await box.pressSequentially("see !");
  await expect(list.getByRole("option", { name: /Checkout with discounts/ })).toBeVisible();
  // pick !1 with the arrows, wherever it sits in the list
  const options = await list.getByRole("option").allInnerTexts();
  const at = options.findIndex((t) => t.includes("Checkout with discounts"));
  for (let i = 0; i < at; i++) await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Tab");
  await expect(box).toHaveValue("cc @root see !1 ");
  // Escape closes the list and keeps the text
  await box.pressSequentially("#");
  await page.keyboard.press("Escape");
  await expect(list).toHaveCount(0);
});

test("hovering a reference or a name shows a card", async ({ page }) => {
  test.skip(isMobile(page), "hover is a pointer feature");
  await page.goto(`${MR}/2`);
  const box = page.getByRole("textbox", { name: /comment/i }).last();
  await box.fill("Builds on !1, cc @root");
  await page.getByRole("tab", { name: "Preview" }).last().click();
  const preview = page.locator(".markdown", { hasText: "Builds on" }).last();
  await preview.locator("a.ref-mr").hover();
  const card = page.getByRole("tooltip");
  await expect(card).toContainText("Checkout with discounts");
  await expect(card).toContainText("feature/checkout");
  await expect(card).toContainText("main");
  await page.mouse.move(0, 0);
  await expect(card).toHaveCount(0);
  await preview.locator("a.user-mention").hover();
  await expect(page.getByRole("tooltip")).toContainText("@root");
  await expect(page.getByRole("tooltip")).toContainText("Member since");
  await page.mouse.move(0, 0);
  // branches (their chips) and commits
  await page.locator("a.ref-chip", { hasText: "feature/checkout" }).first().hover();
  await expect(page.getByRole("tooltip")).toContainText("Branch");
  await expect(page.getByRole("tooltip")).toContainText("feature/checkout");
  await page.mouse.move(0, 0);
  // the branch's last commit, on the Overview's glance at the code
  await page.goto(P);
  await page.locator(`.code-glance-commit a[href*="/-/commit/"]`).hover();
  await expect(page.getByRole("tooltip")).toContainText("Commit");
  await expect(page.getByRole("tooltip")).toContainText("authored");
});

test("each push in the activity, what it changed, and what came since a review", async ({ page }) => {
  const { web, project, mr, api, remove } = await othersMergeRequest(page, "pushes");
  try {
    const url = `/projects/${project.id}/merge_requests/${mr.iid}`;
    const push = async (file: string, version: number) => {
      await api("post", `/projects/${project.id}/repository/commits`, { branch: "fix-total", commit_message: `Add ${file}`, actions: [{ action: "create", file_path: file, content: `${file}\n` }] });
      await expect.poll(async () => (await api("get", url)).versions.length).toBe(version);
    };
    await api("post", `${url}/approve`, {});
    await push("one.txt", 2);
    await push("two.txt", 3);
    // who pushed, in words, and what that push alone changed
    await page.goto(`${web}/-/merge_requests/${mr.iid}`);
    const pushes = page.locator(".tl-row", { hasText: `${ADMIN} pushed 1 commit` });
    await expect(pushes).toHaveCount(2);
    await pushes.first().getByRole("link", { name: "See what changed" }).click();
    const added = page.locator(".diff-line.add");
    await expect(added).toHaveText([/one\.txt/]);
    const which = page.getByRole("combobox", { name: "Which changes" });
    await expect(which).toContainText("Pushed");
    // both, since the approval
    await which.click();
    await page.getByRole("option", { name: /^Since your review/ }).click();
    await expect(added).toHaveText([/one\.txt/, /two\.txt/]);
    if (!isMobile(page)) {
      // a comment written there stays there, and is with all the changes too
      await added.last().hover();
      await added.last().getByRole("button", { name: "Comment on this line" }).click();
      await page.getByRole("textbox", { name: "Line comment" }).fill("Is this one needed?");
      await page.getByRole("button", { name: "Comment", exact: true }).click();
      await expect(page.locator(".thread", { hasText: "Is this one needed?" })).toBeVisible();
      await expect(which).toContainText("Since your review");
      await expect(added).toHaveCount(2);
    }
    await which.click();
    await page.getByRole("option", { name: "All changes" }).click();
    await expect(added).toHaveCount(3);
    if (!isMobile(page)) await expect(page.locator(".thread", { hasText: "Is this one needed?" })).toBeVisible();
    // the notes of before said "added version N" for another target too, where nothing was pushed
    await api("post", `/projects/${project.id}/repository/commits`, { branch: "release", start_branch: "main", commit_message: "Cut", actions: [{ action: "create", file_path: "CUT", content: "1\n" }] });
    await api("put", url, { target_branch: "release" });
    await expect.poll(async () => (await api("get", url)).versions.length).toBe(4);
    await page.route(/\/merge_requests\/\d+\/notes/, async (route) => {
      const response = await route.fetch();
      const notes = await response.json();
      const before = (version: number) => ({ ...notes[0], id: 1e9 + version, system: true, body: `added version ${version} (1 commit)`, author_username: null });
      await route.fulfill({ response, json: [...notes, before(3), before(4)] });
    });
    await page.goto(`${web}/-/merge_requests/${mr.iid}`);
    await expect(pushes).toHaveCount(2);
    await expect(page.locator(".tl-row", { hasText: "New commits were pushed" })).toHaveCount(1);
    await expect(page.locator(".tl-row", { hasText: "changed the target branch to release" })).toHaveCount(1);
  } finally {
    await remove();
  }
});

test("suggest a change on a line, then apply it", async ({ page }) => {
  test.skip(isMobile(page), "the file list is desktop-only");
  await page.goto(`${MR}/1/diffs`);
  await page.locator(".diff-tree-item", { hasText: "app.ts" }).click();
  const line = page.locator(".diff-line.add", { hasText: "export const VERSION = 2;" }).first();
  await line.hover();
  await line.getByRole("button", { name: "Comment on this line" }).click();
  await page.getByRole("button", { name: "Suggest a change" }).click();
  const box = page.getByRole("textbox", { name: "Line comment" });
  await expect(box).toHaveValue("```suggestion\nexport const VERSION = 2;\n```\n");
  // same text: applying it changes nothing in the fixture other tests read
  await page.getByRole("button", { name: "Comment", exact: true }).click();
  const thread = page.locator(".thread", { has: page.locator("code[class^='language-suggestion']") }).last();
  await expect(thread.locator("pre")).toBeVisible();
  await thread.getByRole("button", { name: "Apply suggestion" }).click();
  await expect(page.locator(".toast.ok").last()).toContainText("Suggestion committed to feature/checkout");
  await expect(thread.locator(".suggestion-state")).toContainText("Applied in");
});

test("j/k move a line cursor, J extends it, c comments on the lines", async ({ page }) => {
  test.skip(isMobile(page), "keyboard review is a desktop flow");
  // !2 (one small file): its threads stay out of !1's n/p test
  await page.goto(`${MR}/2/diffs`);
  await expect(page.locator(".diff-line.add").first()).toBeVisible();
  await page.keyboard.press("j");
  await expect(page.locator(".diff-line.cursor")).toHaveCount(1);
  await page.keyboard.press("Shift+J");
  await page.keyboard.press("Shift+J");
  await expect(page.locator(".diff-line.selected")).toHaveCount(3);
  await page.keyboard.press("c");
  const composer = page.locator("form.thread", { has: page.getByRole("textbox", { name: "Line comment" }) });
  await expect(composer).toContainText(/Commenting on lines \d+–\d+/);
  await composer.getByRole("textbox", { name: "Line comment" }).fill("three lines at once");
  await composer.getByRole("button", { name: "Comment", exact: true }).click();
  await expect(page.locator(".thread-head", { hasText: /checkout\.ts:\d+–\d+/ }).first()).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.locator(".diff-line.selected")).toHaveCount(0);
});

test("drag over line numbers selects a range", async ({ page }) => {
  test.skip(isMobile(page), "dragging is a pointer feature");
  // the file view: #L3-7
  await page.goto(`${P}/-/blob/main/long.txt`);
  const ln = (n: number) => page.locator(`#L${n} .ln a`);
  await ln(3).hover();
  await page.mouse.down();
  await ln(5).hover();
  await ln(7).hover();
  await page.mouse.up();
  await expect(page).toHaveURL(/#L3-7$/);
  await expect(page.locator(".code-line.target")).toHaveCount(5);
  // a diff: dragging over two lines opens a comment on both
  await page.goto(`${MR}/1/diffs`);
  const rows = page.locator(".diff-line.add");
  await expect(rows.nth(1)).toBeVisible();
  await rows.nth(0).locator(".n").last().hover({ position: { x: 30, y: 10 } });
  await page.mouse.down();
  await rows.nth(1).locator(".n").last().hover({ position: { x: 30, y: 10 } });
  await page.mouse.up();
  await expect(page.locator("form.thread")).toContainText(/Commenting on lines \d+–\d+/);
});

test("forgot password, reset and email links", async ({ browser }) => {
  // signed out
  const ctx = await browser.newContext({ storageState: { cookies: [], origins: [] } });
  const page = await ctx.newPage();
  await page.goto("/login");
  await page.getByLabel("Username or email").fill("root");
  await page.getByRole("link", { name: "Forgot password?" }).click();
  // a server without email (email.smtp_url) promises no link: it says whom to ask
  const { email_enabled } = await (await page.request.get("/api/v1/setup")).json();
  if (email_enabled) {
    await expect(page.getByLabel("Username or email")).toHaveValue("root");
    await page.getByRole("button", { name: "Send the link" }).click();
    await expect(page.getByText(/If an account matches “root”, we sent a link/)).toBeVisible();
  } else {
    await expect(page.getByText(/This instance sends no email/)).toBeVisible();
    await expect(page.getByRole("button", { name: "Send the link" })).toHaveCount(0);
  }
  // a link that is not (or no longer) valid says so
  await page.goto("/reset-password?token=not-a-real-token");
  await page.getByLabel("New password").fill("a-long-new-password");
  await page.getByRole("button", { name: "Set the password" }).click();
  await expect(page.locator(".alert, .error-box, [role=alert]").first()).toContainText(/invalid or has expired/);
  // signed out, a confirmation link asks to sign in first
  await page.goto("/verify-email?token=not-a-real-token");
  await expect(page.getByRole("link", { name: "Sign in to confirm" })).toHaveAttribute("href", /\/login\?next=%2Fverify-email%3Ftoken%3Dnot-a-real-token/);
  await ctx.close();
});

test("a confirmation link asks before it confirms", async ({ page }) => {
  let asked = 0;
  await page.route("**/api/v1/auth/email/confirm", (r) => (asked++, r.fulfill({ json: { email: "new@example.com" } })));
  await page.goto("/verify-email?token=some-token");
  await expect(page.getByText("Give @root the address this link was sent to?")).toBeVisible();
  expect(asked).toBe(0);
  await page.getByRole("button", { name: "Confirm the address" }).click();
  await expect(page.getByText("new@example.com is confirmed.")).toBeVisible();
  expect(asked).toBe(1);
});

// a 2x2 red PNG
const PNG = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAEElEQVR4nGO4o6YGRAwQCgAjRgSh7v9IEwAAAABJRU5ErkJggg==",
  "base64",
);

test("upload a picture, see it next to your name, remove it", async ({ page }) => {
  await page.goto("/profile/profile");
  const section = page.locator("section", { has: page.getByRole("heading", { name: "Picture" }) });
  await section.getByLabel("Picture file").setInputFiles({ name: "me.png", mimeType: "image/png", buffer: PNG });
  await expect(page.locator(".toast.ok").last()).toContainText("Picture updated");
  // the top-right menu shows it, and so do other places by username
  await expect(page.locator(".avatar-btn .avatar img.shown")).toBeVisible();
  await page.goto("/root");
  await expect(page.locator(".profile-head .avatar img.shown")).toBeVisible();
  await page.goto("/profile/profile");
  await section.getByRole("button", { name: "Remove" }).click();
  await page.getByRole("alertdialog", { name: "Remove this picture?" }).getByRole("button", { name: "Remove picture" }).click();
  await expect(page.locator(".toast.ok").last()).toContainText("Picture removed");
  await expect(page.locator(".avatar-btn .avatar img")).toHaveCount(0);
});

test("edit a file in the browser onto a new branch, add and delete files, manage branches", async ({ page }) => {
  const project = await (await page.request.get(`/api/v1/resolve?path=${P.slice(1)}`)).json();
  const csrf = await csrfHeaders(page);
  const branch = `e2e-edit-${Date.now() % 100000}`;
  try {
    // edit README on main, committed to a new branch → the new merge request form
    // the file's own editor is reached by its address (the file's pencil opens the web IDE)
    await page.goto(`${P}/-/edit/main/README.md`);
    const editor = page.getByRole("textbox", { name: "File content" });
    await expect(editor).toContainText("A fixture project");
    await editor.fill("# Shop\n\nEdited in the browser.\n");
    await page.getByRole("radio", { name: /new branch and open a merge request/ }).check();
    await page.getByRole("textbox", { name: "New branch name" }).fill(branch);
    await page.getByRole("button", { name: "Commit changes" }).click();
    await expect(page.getByRole("heading", { name: "New merge request" })).toBeVisible();
    await expect(page).toHaveURL(new RegExp(`source=${branch}`));
    // a new file, straight on that branch, in the single-file editor (by its address: the files
    // have no New file, the web IDE adds them; the Smart View writes assay.toml through it)
    await page.goto(`${P}/-/new/${branch}/docs`);
    await page.getByLabel("File path").fill("docs/added.md");
    await page.getByRole("textbox", { name: "File content" }).fill("Added\n");
    await page.getByRole("button", { name: "Commit changes" }).click();
    await expect(page.getByText("Added", { exact: true })).toBeVisible();
    // deleted again: from its head, or its ⋯ where its icons have no room (a phone, a laptop with
    // the tree beside it)
    const more = page.getByRole("button", { name: "More on this file" });
    // the file's page, not the editor's text still there
    await expect(more.or(page.getByRole("link", { name: "Delete this file" }))).toBeVisible();
    if (await more.isVisible()) {
      await more.click();
      await page.getByRole("menuitem", { name: "Delete this file" }).click();
    } else await page.getByRole("link", { name: "Delete this file" }).click();
    await page.getByRole("button", { name: "Delete the file" }).click();
    await expect(page.getByRole("link", { name: "added.md" })).toHaveCount(0);
    // the branches page: create and delete one
    await page.goto(`${P}/-/branches`);
    await page.getByRole("button", { name: "Create a branch" }).click();
    const branchWindow = page.getByRole("dialog", { name: "Create a branch" });
    await branchWindow.getByLabel("Branch name").fill(`${branch}-b`);
    await branchWindow.getByRole("button", { name: "Create branch" }).click();
    await expect(page.locator(".toast.ok").last()).toContainText("created");
    await page.getByRole("button", { name: `Actions for ${branch}-b` }).click();
    await page.getByRole("menuitem", { name: "Delete branch" }).click();
    await page.getByRole("alertdialog").getByRole("button", { name: "Delete branch" }).click();
    await expect(page.getByRole("link", { name: `${branch}-b`, exact: true })).toHaveCount(0);
  } finally {
    // keep the "recently pushed branches" banner of the other tests intact
    for (const b of [branch, `${branch}-b`]) await page.request.delete(`/api/v1/projects/${project.id}/repository/branches/${b}`, { headers: csrf });
  }
});

test("the file editor colors the code and searches it", async ({ page }) => {
  await page.goto(`${P}/-/edit/main/src/cart.rs`);
  const editor = page.locator(".code-editor");
  // the grammar comes on its own, after the text
  await expect(editor.locator(".tok-keyword").first()).toBeVisible();
  await expect(editor.locator(".cm-lineNumbers")).toBeVisible();
  await page.getByRole("textbox", { name: "File content" }).press("ControlOrMeta+f");
  await expect(editor.getByRole("textbox", { name: "Find" })).toBeFocused();
});

test("tag, release with a file, download it, edit and delete", async ({ page }) => {
  const project = await (await page.request.get(`/api/v1/resolve?path=${P.slice(1)}`)).json();
  const csrf = await csrfHeaders(page);
  const tag = `e2e-v${Date.now() % 100000}`;
  try {
    // a tag from the Tags page
    await page.goto(`${P}/-/tags`);
    await page.getByRole("button", { name: "Create a tag" }).click();
    const tagWindow = page.getByRole("dialog", { name: "Create a tag" });
    await tagWindow.getByLabel("Tag name").fill(tag);
    await tagWindow.getByLabel(/^Message/).fill("Annotated");
    await tagWindow.getByRole("button", { name: "Create tag" }).click();
    await expect(page.locator(".toast.ok").last()).toContainText("created");
    // its release: the tag is chosen from those without one, or typed there to make a new one
    await page.goto(`${P}/-/releases/new`);
    await expect(page.getByRole("heading", { name: "New release" })).toBeVisible();
    const chosen = page.getByRole("combobox", { name: "Tag", exact: true });
    await chosen.click();
    await page.getByRole("combobox", { name: /^Filter/ }).fill(`${tag}-next`);
    await expect(page.getByRole("group", { name: "New tag" }).getByRole("option")).toHaveText([`${tag}-next`]);
    await page.keyboard.press("Enter");
    await expect(page.getByRole("combobox", { name: "Create the tag from" })).toHaveText("main");
    await chosen.click();
    await page.getByRole("option", { name: tag, exact: true }).click();
    await expect(chosen).toHaveText(tag);
    await expect(page.getByRole("combobox", { name: "Create the tag from" })).toHaveCount(0);
    // with notes (and a file attached in them) and a release file
    await page.getByLabel(/^Title/).fill(`Shop ${tag}`);
    await page.getByRole("textbox", { name: "Release notes" }).fill("First cut.\n");
    await page.getByLabel("Files to attach").setInputFiles({ name: "shot.png", mimeType: "image/png", buffer: Buffer.from("png") });
    await expect(page.getByRole("textbox", { name: "Release notes" })).toHaveValue(/!\[shot\.png\]\(\/-\/project\/\d+\/uploads\//);
    await page.getByLabel("Release files").setInputFiles({ name: "shop.tar.gz", mimeType: "application/gzip", buffer: Buffer.from("tarball bytes") });
    await expect(page.getByText("shop.tar.gz")).toBeVisible();
    // a link to what is elsewhere: Enter adds it, and does not send the release
    await page.getByRole("button", { name: "Add a link" }).click();
    await page.getByLabel("Link name").fill("The shop's handbook");
    await page.getByLabel("URL").fill("https://example.com/handbook");
    await page.getByLabel("URL").press("Enter");
    await expect(page.getByRole("button", { name: "Add a link" })).toBeVisible();
    await page.getByRole("button", { name: "Create release" }).click();
    await expect(page.getByRole("heading", { name: `Shop ${tag}` })).toBeVisible();
    await expect(page.getByRole("link", { name: "The shop's handbook" })).toHaveAttribute("href", "https://example.com/handbook");
    // the asset's permanent link serves the file
    const href = await page.getByRole("link", { name: "shop.tar.gz" }).getAttribute("href");
    expect(href).toContain(`/-/releases/${tag}/downloads/shop.tar.gz`);
    const file = await page.request.get(href!);
    expect(await file.text()).toBe("tarball bytes");
    // listed, and shown on its tag
    await page.goto(`${P}/-/releases`);
    await expect(page.getByRole("article", { name: `Release Shop ${tag}` })).toBeVisible();
    await page.goto(`${P}/-/tags`);
    await expect(page.getByRole("link", { name: `Shop ${tag}` })).toBeVisible();
    // edited: its date shows as saved, and another day keeps its time
    await page.getByRole("link", { name: `Shop ${tag}` }).click();
    await page.getByRole("link", { name: `Edit release Shop ${tag}` }).click();
    await page.getByLabel(/^Title/).fill(`Shop ${tag} final`);
    const when = page.getByRole("group", { name: "Release date" });
    await expect(when.getByLabel("Date", { exact: true })).toHaveValue(/^\d{4}-\d{2}-\d{2}$/);
    const time = await when.getByLabel("Time", { exact: true }).inputValue();
    expect(time).toMatch(/^\d{2}:\d{2}$/);
    await when.getByLabel("Date", { exact: true }).fill("2020-01-02");
    await page.getByRole("button", { name: "Save changes" }).click();
    await expect(page.getByRole("heading", { name: `Shop ${tag} final` })).toBeVisible();
    await page.getByRole("link", { name: `Edit release Shop ${tag} final` }).click();
    await expect(when.getByLabel("Date", { exact: true })).toHaveValue("2020-01-02");
    await expect(when.getByLabel("Time", { exact: true })).toHaveValue(time);
    await page.getByRole("link", { name: "Cancel", exact: true }).click();
    await expect(page.getByRole("heading", { name: `Shop ${tag} final` })).toBeVisible();
    // deleted: the tag stays
    await page.getByRole("button", { name: `Delete release Shop ${tag} final` }).click();
    await page.getByRole("alertdialog").getByRole("button", { name: "Delete release" }).click();
    await expect(page).toHaveURL(new RegExp(`${P}/-/releases$`));
    await expect(page.getByRole("article", { name: `Release Shop ${tag} final` })).toHaveCount(0);
  } finally {
    await page.request.delete(`/api/v1/projects/${project.id}/repository/tags/${tag}`, { headers: csrf });
  }
});

test("choose notification levels: a default, and per project", async ({ page }) => {
  const csrf = await csrfHeaders(page);
  const project = await (await page.request.get(`/api/v1/resolve?path=${P.slice(1)}`)).json();
  try {
    await page.goto("/profile/notifications");
    const group = page.getByRole("radiogroup", { name: "Default notification level" });
    await expect(group.getByRole("radio", { name: /Participate/ })).toBeChecked();
    await group.getByRole("radio", { name: /On mention/ }).check();
    await expect(page.locator(".toast.ok").last()).toContainText("On mention");
    await page.reload();
    await expect(group.getByRole("radio", { name: /On mention/ })).toBeChecked();

    await page.goto(P);
    await page.getByRole("button", { name: "Notifications: On mention" }).click();
    await page.getByRole("menuitem", { name: /^Watch/ }).click();
    await expect(page.getByRole("button", { name: "Notifications: Watch" })).toBeVisible();
    await page.reload();
    await expect(page.getByRole("button", { name: "Notifications: Watch" })).toBeVisible();
  } finally {
    await page.request.put("/api/v1/user/notification_settings", { data: { level: "participating" }, headers: csrf });
    await page.request.put(`/api/v1/projects/${project.id}/notification_settings`, { data: { level: "global" }, headers: csrf });
  }
});

test("protect tags in settings; protected tags are marked", async ({ page }) => {
  const csrf = await csrfHeaders(page);
  const project = await (await page.request.get(`/api/v1/resolve?path=${P.slice(1)}`)).json();
  const pattern = `e2e-p${Date.now() % 100000}-*`;
  const tag = pattern.replace("*", "1");
  try {
    await page.goto(`${P}/-/settings/repository`);
    await page.getByRole("button", { name: "Protect a tag" }).click();
    const protect = page.getByRole("dialog", { name: "Protect a tag" });
    await protect.getByLabel(/^Tag or pattern/).fill(pattern);
    await protect.getByRole("button", { name: "Protect tags" }).click();
    await expect(page.locator('[aria-label="Protected tags"]')).toContainText(pattern);
    await page.request.post(`/api/v1/projects/${project.id}/repository/tags`, { headers: csrf, data: { tag_name: tag, ref: "main" } });
    await page.goto(`${P}/-/tags`);
    await expect(page.locator(".version", { hasText: tag }).locator(".pill", { hasText: "protected" })).toHaveText("protected");
  } finally {
    await page.request.delete(`/api/v1/projects/${project.id}/repository/tags/${tag}`, { headers: csrf });
    const rules = await (await page.request.get(`/api/v1/projects/${project.id}/protected_tags`)).json();
    for (const r of rules) if (r.name === pattern) await page.request.delete(`/api/v1/projects/${project.id}/protected_tags/${r.id}`, { headers: csrf });
  }
});

test("an unsubscribe link that is not valid says so", async ({ page }) => {
  await page.goto("/unsubscribe?u=1&p=1&s=forged");
  await expect(page.getByText("This link is not valid any more.")).toBeVisible();
});

test("an unsubscribe link cannot point the page at another API route", async ({ page }) => {
  const posts: string[] = [];
  page.on("request", (r) => r.method() === "POST" && posts.push(r.url()));
  await page.goto("/unsubscribe?u=1&p=1&s=..%2F..%2Fprojects%2F1%2Fhooks");
  await expect(page.getByText("This link is not valid any more.")).toBeVisible();
  await expect(page.getByRole("button", { name: /Stop emails/ })).toHaveCount(0);
  expect(posts).toEqual([]);
});

test("the bell: a failed pipeline arrives live, and each kind has its switches", async ({ page }) => {
  const csrf = await csrfHeaders(page);
  // whether this instance sends email: its switches show only then
  const emailEnabled: boolean = (await (await page.request.get("/api/v1/setup")).json()).email_enabled;
  await page.request.post("/api/v1/user/notifications/read", { headers: csrf });
  await page.goto("/");
  await expect(page.getByRole("button", { name: "Notifications", exact: true })).toBeVisible();
  // a workflow that does not read (GitLab's `script:` where steps go): the pipeline of the push is born failed
  const fresh = await freshProject(page, "bell", { ".forgust/workflows/ci.yml": "on: push\njobs:\n  job:\n    image: alpine\n    script: x\n" });
  try {
    // no reload: the event stream brings it, and it shows on screen
    await expect(page.locator(".toast.notice").last()).toContainText("failed: Pipeline #1 on main");
    await page.getByRole("button", { name: "Notifications: 1 unread" }).click();
    const item = page.locator(".inbox").getByRole("link", { name: /Pipeline #1 on main/ });
    await expect(item).toContainText("failed");
    await item.click();
    await at(page, `${fresh.web}/-/pipelines/1`);
    // the click focused the link (its hover card is asked for) and the list closed
    // under it: no card may show up in a corner afterwards
    await page.waitForTimeout(700);
    await expect(page.locator(".hover-card")).toHaveCount(0);
    await expect(page.getByRole("button", { name: "Notifications", exact: true })).toBeVisible();

    await page.goto("/profile/notifications");
    // an instance that sends no email has no Email column, and says why
    if (!emailEnabled) {
      await expect(page.getByText("This instance sends no email")).toBeVisible();
      await expect(page.getByRole("checkbox", { name: "Failed pipelines: email" })).toHaveCount(0);
    } else await expect(page.getByRole("checkbox", { name: "Fixed pipelines: email" })).not.toBeChecked();
    const box = page.getByRole("checkbox", { name: `Failed pipelines: ${emailEnabled ? "email" : "on screen"}` });
    await expect(box).toBeChecked();
    await box.uncheck();
    await expect(box).not.toBeChecked();
    await page.reload();
    await expect(box).not.toBeChecked();
    await expect(page.getByRole("checkbox", { name: "Failed pipelines: in app" })).toBeChecked();
  } finally {
    const channel = emailEnabled ? "email" : "screen";
    await page.request.put("/api/v1/user/notification_channels", { data: { kind: "pipeline_failed", channel, enabled: true }, headers: csrf });
    await fresh.remove();
  }
});
