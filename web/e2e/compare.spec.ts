// Comparing two refs is a way of reading the commits: what was read stays in its place, what it is compared
// with is chosen from a list, the address says both, and one click leads back. Its commits are the commits
// page's own rows, down to the other one; its code is a tab. What the server says of the two is in
// crates/forgust-server/tests/m3_merge_requests.rs; here, what the page makes of it.
import { type Page } from "@playwright/test";
import { expect, freshProject, isMobile, P, SEED, test } from "./fixtures";

/** The two boxes of the page: what is read, then what it is compared with. */
const boxes = (page: Page) => page.locator(".repo-toolbar button.select");

/** Opens a box, types in its filter, and gives its list. */
async function filter(page: Page, box: number, text: string) {
  await boxes(page).nth(box).click();
  const list = page.locator(".select-menu.combo");
  await list.getByRole("combobox").fill(text);
  return list;
}

const titles = (page: Page) => page.locator(".flow-came .flow-name");
/** How the two stand, by the first one's name; and under its last commit, by the other's. */
const stands = (page: Page) => page.locator(".flow-now").first();
const foot = (page: Page) => page.locator(".flow-rows > .flow-row").last();
const tab = (page: Page, name: string) => page.getByRole("navigation", { name: "Compare" }).getByRole("link", { name });

test("from the commits to a comparison and back", async ({ page }) => {
  const { web, git, commit, project, api, remove } = await freshProject(page, "between", { "README.md": "# Between\n" });
  try {
    git("tag", "v1.0");
    git("push", "-q", "origin", "v1.0");
    // no release yet: nothing says what to compare it with
    await page.goto(`${web}/-/commits/main`);
    await page.locator(".repo-toolbar").getByRole("link", { name: "Compare" }).click();
    await expect(page).toHaveURL(/\/-\/compare$/);
    await expect(boxes(page)).toHaveText(["main", "Choose…"]);
    await expect(page.getByText("Choose a branch, a tag or a commit to compare main with.")).toBeVisible();

    await api("post", `/projects/${project.id}/releases`, { tag_name: "v1.0", name: "One", description: "" });
    commit("feat!: a second page", { "two.md": "2\n" });
    commit("docs: say so", { "README.md": "# Two pages\n" });
    git("push", "-q", "origin", "main");
    await page.goto(`${web}/-/commits/main`);
    await page.locator(".repo-toolbar").getByRole("link", { name: "Compare" }).click();
    // what came since the last release, and the address says it
    await expect(page).toHaveURL(/\/-\/compare\/v1\.0\.\.\.main$/);
    await expect(boxes(page)).toHaveText(["main", "v1.0"]);
    await expect(titles(page)).toHaveText(["docs: say so", "feat!: a second page"]);
    await expect(stands(page)).toContainText("2 commits since v1.0");
    await expect(stands(page)).toContainText("1 breaking");
    await expect(foot(page)).toHaveText(/v1\.0.*(now|ago)$/);
    await expect(page).toHaveTitle(/^v1\.0\.\.\.main · Compare/);
    // a merge request does not go into a tag
    await expect(page.getByRole("link", { name: "Open a merge request" })).toHaveCount(0);
    if (!isMobile(page)) {
      // still among the commits
      await expect(page.locator(".sidebar .side-link.active")).toHaveText(["Commits"]);
      await expect(page.locator(".breadcrumbs").getByRole("link", { name: "Commits" })).toBeVisible();
    }

    // the other way round there is nothing, and what there is this way is one click away
    await page.getByRole("button", { name: "Swap the two" }).click();
    await expect(boxes(page)).toHaveText(["v1.0", "main"]);
    await expect(page.getByText("main already has everything v1.0 has.")).toBeVisible();
    await page.getByRole("link", { name: "See the 2 commits v1.0 doesn't have" }).click();
    await expect(titles(page)).toHaveCount(2);
    // the boxes follow the address
    await page.goBack();
    await expect(boxes(page)).toHaveText(["v1.0", "main"]);
    await page.goForward();
    await expect(boxes(page)).toHaveText(["main", "v1.0"]);

    await page.getByRole("link", { name: "Back to commits" }).click();
    await expect(page).toHaveURL(/\/-\/commits\/main$/);
  } finally {
    await remove();
  }
});

test("both ways, its code beside its commits, and the merge request that is open", async ({ page }) => {
  const on = await freshProject(page, "beside", { "README.md": "# Beside\n", "a.txt": "a\n" });
  const { web, git, commit, project, api, remove } = on;
  try {
    git("checkout", "-q", "-b", "feat");
    commit("feat: b", { "b.txt": "b\n" });
    commit("feat: c", { "c.txt": "c\n", "d.txt": "d\n" });
    git("checkout", "-q", "main");
    commit("fix: a", { "a.txt": "A\n" });
    git("checkout", "-q", "--orphan", "pages");
    git("rm", "-q", "-rf", ".");
    commit("the site", { "index.html": "<p>hi</p>\n" });
    git("push", "-q", "origin", "main", "feat", "pages");

    await page.goto(`${web}/-/compare/main...feat`);
    await expect(titles(page)).toHaveText(["feat: c", "feat: b"]);
    await expect(stands(page)).toContainText("2 commits main doesn't have");
    await expect(foot(page)).toHaveText(/^feat and main split here/);
    await expect(tab(page, "Commits")).toHaveText("Commits 2");
    await expect(tab(page, "Changes")).toHaveText("Changes 3");
    await expect(page.getByRole("link", { name: "Open a merge request" })).toHaveAttribute("href", `${web}/-/merge_requests/new?source=feat&target=main`);

    // its code, and what is not in it; the other way round is its code too
    await tab(page, "Changes").click();
    await expect(page).toHaveURL(/main\.\.\.feat\?view=changes$/);
    await expect(page.getByText("Only what feat changed since the two split")).toBeVisible();
    await expect(page.locator(".diff-facts")).toContainText("3 files changed");
    await page.getByRole("link", { name: "main has 1 commit of its own" }).click();
    await expect(page).toHaveURL(/feat\.\.\.main\?view=changes$/);
    await expect(tab(page, "Changes")).toHaveText("Changes 1");
    await expect(page.locator(".diff-facts")).toContainText("1 file changed");
    await tab(page, "Commits").click();
    await expect(titles(page)).toHaveText(["fix: a"]);
    await expect(stands(page)).toContainText("feat has 2 commits of its own");

    // opened, it is there to go to, instead of a form that would be refused
    const { iid } = await api("post", `/projects/${project.id}/merge_requests`, { source_branch: "feat", target_branch: "main", title: "B, c and d" });
    await page.goto(`${web}/-/compare/main...feat`);
    await page.getByRole("link", { name: `Merge request !${iid}` }).click();
    await expect(page).toHaveURL(new RegExp(`/-/merge_requests/${iid}$`));

    // two that share nothing: no foot to go down to, and all that differs
    await page.goto(`${web}/-/compare/main...pages`);
    await expect(titles(page)).toHaveText(["the site"]);
    await expect(stands(page)).toContainText("main has 2 commits of its own");
    await expect(page.getByText("split here")).toHaveCount(0);
    await tab(page, "Changes").click();
    await expect(page.getByText("The two share no commit: this is all that differs between them")).toBeVisible();
    // one and the same
    await page.goto(`${web}/-/compare/main...${git("rev-parse", "main")}`);
    await expect(page.getByText(/^[0-9a-f]{8} and main are on the same commit\.$/)).toBeVisible();
  } finally {
    await remove();
  }
});

test("many commits, a name with # and %, a tag, and a commit that is not there", async ({ page }) => {
  const odd = "fix/#12-100%";
  const { web, git, remove } = await freshProject(page, "compare", { "README.md": "# Compare\n" });
  try {
    git("tag", "v1.0");
    git("branch", "old");
    for (let i = 1; i <= 101; i++) git("commit", "-q", "--allow-empty", "-m", `Step ${i}`);
    git("checkout", "-q", "-b", odd);
    git("commit", "-q", "--allow-empty", "-m", "Fix the total");
    git("push", "-q", "origin", "main", "old", odd, "v1.0");
    await page.goto(`${web}/-/compare/v1.0...main`);
    await expect(tab(page, "Commits")).toHaveText("Commits 101");
    await expect(titles(page).first()).toHaveText("Step 101");
    // a page after the other, and only then the one it goes down to
    await expect(foot(page)).not.toContainText("v1.0");
    const older = page.getByRole("button", { name: "Older" });
    await older.click();
    await older.click();
    await expect(older).toHaveCount(0);
    await expect(foot(page)).toContainText("v1.0");

    await (await filter(page, 0, "#12")).getByRole("option", { name: odd }).click();
    await expect(titles(page).first()).toHaveText("Fix the total");
    await expect(boxes(page)).toHaveText([odd, "v1.0"]);
    await page.reload();
    await expect(titles(page).first()).toHaveText("Fix the total");

    // a commit is typed; the one that is not there is named, and another can be chosen
    await filter(page, 1, "abcdef12");
    await page.keyboard.press("Enter");
    await expect(page.getByText("abcdef12 is not a branch, a tag or a commit of this project.")).toBeVisible();
    await expect(boxes(page)).toHaveText([odd, "abcdef12"]);

    // a merge request's page lists them all: the marks of more commits than the server takes at once
    // are all asked, none refused
    const asked: number[] = [];
    page.on("response", (r) => {
      if (/\/(signatures|commit_statuses)\b/.test(r.url())) asked.push(r.status());
    });
    await page.goto(`${web}/-/merge_requests/new?source=main&target=old`);
    await expect(page.locator(".commit-row")).toHaveCount(101);
    await expect.poll(() => asked).toEqual([200, 200, 200, 200]);
  } finally {
    await remove();
  }
});

test("the branch of Files and of Commits is chosen as Compare's: a name typed, or a commit", async ({ page }) => {
  await page.goto(`${P}/-/commits/main`);
  await filter(page, 0, SEED.recent.slice(0, 6));
  await page.keyboard.press("Enter");
  await expect(page).toHaveURL(new RegExp(`/-/commits/${SEED.recent}$`));
  const [sha] = (await titles(page).first().getAttribute("href"))!.match(/[0-9a-f]{8}(?=[0-9a-f]*$)/)!;
  await page.goto(`${P}/-/tree/main`);
  const box = page.locator("button.ref-picker");
  await box.click();
  await page.locator(".select-menu.combo").getByRole("combobox").fill(sha);
  await page.keyboard.press("Enter");
  await expect(page).toHaveURL(new RegExp(`/-/tree/${sha}$`));
  await expect(box).toHaveText(sha);
});
