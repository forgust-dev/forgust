// The Branches and Tags pages. Branches: each in its place (theirs, in progress, already in the default one, quiet), a
// group whole, one searched, those already in deleted together. Tags: what each version brought and what comes next, where it
// runs, its source. What the server sorts and counts is in crates/forgust-server/tests/m2_browse.rs; here, what the
// pages make of it.
import { type Page } from "@playwright/test";
import { at, expect, freshProject, isMobile, test } from "./fixtures";

/** A list of branches, by its title. */
const group = (page: Page, title: string | RegExp) => page.locator(".branch-grid section", { has: page.getByRole("heading", { name: title }) });
const branches = (page: Page, title: string | RegExp) => group(page, title).locator(".ref-name");
const version = (page: Page, name: string) => page.locator(".version", { has: page.getByRole("link", { name, exact: true }) });

/** What `run` commits is of that day. */
function dated(day: string, run: () => void) {
  process.env.GIT_AUTHOR_DATE = process.env.GIT_COMMITTER_DATE = `${day}T10:00:00Z`;
  try {
    run();
  } finally {
    delete process.env.GIT_AUTHOR_DATE;
    delete process.env.GIT_COMMITTER_DATE;
  }
}

/** The day it was `days` ago. */
const daysAgo = (days: number) => new Date(Date.now() - days * 86_400_000).toISOString().slice(0, 10);

test("branches: theirs, those in progress, and those already in main, deleted together", async ({ page }) => {
  const { api, git, commit, project, web, remove } = await freshProject(page, "branches", { "README.md": "# Branches\n" });
  const bea = `bea-${Date.now() % 1_000_000}`;
  const password = "a-long-test-password";
  const user = await api("post", "/admin/users", { username: bea, email: `${bea}@example.com`, password });
  try {
    await api("post", `/projects/${project.id}/members`, { username: bea, access_level: "developer" });
    const hers = new URL(project.http_url);
    hers.username = bea;
    hers.password = password;
    const branch = (name: string, by = "origin") => {
      git("checkout", "-q", "-B", name, "main");
      commit(`feat: ${name}`, { [`${name.replace("/", "-")}.md`]: `${name}\n` });
      git("push", "-q", by, name);
    };
    branch("feat/mine");
    // a day apart: branches are sorted by the second, and two commits of the same one go by name
    dated(daysAgo(2), () => branch("feat/hers", hers.toString()));
    dated("2024-02-03", () => branch("old/spike", hers.toString()));
    for (const [name, method, days] of [
      ["feat/merged", "merge", 2],
      ["feat/squashed", "squash", 1],
    ] as const) {
      dated(daysAgo(days), () => branch(name));
      // a push is written down after it: once merged, it would be one made since the merge
      await expect.poll(async () => (await api("get", `/projects/${project.id}/attention`)).pushed_branches.map((b: { name: string }) => b.name)).toContain(name);
      const { iid } = await api("post", `/projects/${project.id}/merge_requests`, { source_branch: name, title: `feat: ${name}` });
      await api("post", `/projects/${project.id}/merge_requests/${iid}/merge`, { method, remove_source_branch: false });
    }
    // merged into another branch than main, which has yet to get it
    git("push", "-q", "origin", "main:staging");
    dated(daysAgo(1), () => branch("feat/staged", hers.toString()));
    const staged = await api("post", `/projects/${project.id}/merge_requests`, { source_branch: "feat/staged", target_branch: "staging", title: "feat: staged" });
    await api("post", `/projects/${project.id}/merge_requests/${staged.iid}/merge`, { method: "merge", remove_source_branch: false });

    await page.goto(`${web}/-/branches`);
    await expect(page.locator(".ref-default .ref-name")).toHaveText("main");
    await expect(branches(page, /^Yours 1$/)).toHaveText(["feat/mine"]);
    await expect(branches(page, /^Others in progress 3$/)).toHaveText(["staging", "feat/staged", "feat/hers"]);
    await expect(branches(page, /^Already in main 2$/)).toHaveText(["feat/squashed", "feat/merged"]);
    // where else it went is said, and what it still waits for is offered
    const elsewhere = group(page, /^Others in progress/).locator(".branch-row", { has: page.getByRole("link", { name: "feat/staged", exact: true }) });
    await expect(elsewhere.getByRole("link", { name: "!3 merged into staging" })).toHaveAttribute("href", `${web}/-/merge_requests/3`);
    await expect(elsewhere.getByRole("link", { name: "Open a merge request" })).toBeVisible();
    // already in: its merge request, and nothing ahead any more
    const squashed = group(page, /^Already in main/).locator(".branch-row", { hasText: "feat/squashed" });
    await expect(squashed.locator(".state")).toHaveText("!2");
    if (!isMobile(page)) await expect(squashed.getByRole("img", { name: "3 behind main" })).toBeVisible();

    // those nobody touches wait behind their title: a list of its own, and back
    await page.getByRole("link", { name: /^Quiet for 3 months 1$/ }).click();
    await expect(page).toHaveURL(/\?show=quiet$/);
    await expect(branches(page, /^Quiet for 3 months 1$/)).toHaveText(["old/spike"]);
    await page.getByRole("link", { name: "All branches" }).click();
    await expect(page).toHaveURL(/\/-\/branches$/);

    // a search goes through all of them, whatever they are
    await page.getByPlaceholder("Filter branches").fill("e");
    await expect(page.getByRole("heading", { name: "6 branches" })).toBeVisible();
    await expect(page.locator(".ref-name")).toContainText(["old/spike"]);
    await page.getByPlaceholder("Filter branches").fill("nothing-like-it");
    await expect(page.getByText("No branch matches “nothing-like-it”.")).toBeVisible();
    await page.getByPlaceholder("Filter branches").fill("");
    await expect(branches(page, /^Yours 1$/)).toHaveText(["feat/mine"]);

    // one made here is theirs at once, with no commit of its own yet; its menu deletes it
    await page.getByRole("button", { name: "Create a branch" }).click();
    const making = page.getByRole("dialog", { name: "Create a branch" });
    await making.getByLabel("Branch name").fill("feat/new");
    await making.getByRole("button", { name: "Create branch" }).click();
    const made = group(page, /^Yours 2$/).locator(".branch-row", { hasText: "feat/new" });
    await expect(made).toContainText("No commits of its own");
    await made.getByRole("button", { name: "Actions for feat/new" }).click();
    await page.getByRole("menuitem", { name: "Delete branch" }).click();
    await page.getByRole("alertdialog", { name: "Delete the branch feat/new?" }).getByRole("button", { name: "Delete branch" }).click();
    await expect(branches(page, /^Yours 1$/)).toHaveText(["feat/mine"]);

    // the merged ones, named, then gone in one go; somebody pushes to one meanwhile: it stays
    await page.getByRole("button", { name: "Delete these 2" }).click();
    const asked = page.getByRole("alertdialog", { name: "Delete these 2 merged branches?" });
    await expect(asked.getByRole("listitem")).toHaveText(["feat/squashed", "feat/merged"]);
    git("checkout", "-q", "feat/merged");
    commit("fix: one more thing", { "more.md": "more\n" });
    git("push", "-q", hers.toString(), "feat/merged");
    await asked.getByRole("button", { name: "Delete 2 branches" }).click();
    await expect(page.locator(".toast.ok").last()).toContainText("Deleted: 1. Kept, as they had changed: 1.");
    await expect(group(page, /^Already in main/)).toHaveCount(0);
    // whoever goes on with it since its merge has it now
    await expect(branches(page, /^Others in progress 4$/)).toHaveText(["feat/merged", "staging", "feat/staged", "feat/hers"]);
    await expect(branches(page, /^Yours 1$/)).toHaveText(["feat/mine"]);

    // theirs without a merge request: one click from it
    await group(page, /^Yours/).locator(".branch-row", { hasText: "feat/mine" }).getByRole("link", { name: "Open a merge request" }).click();
    await at(page, `${web}/-/merge_requests/new`);
  } finally {
    await api("delete", `/admin/users/${user.id}`);
    await remove();
  }
});

test("tags: what each version brought, what comes next, and its source", async ({ page }) => {
  const { api, git, commit, project, web, remove } = await freshProject(page, "versions", { "README.md": "# Versions\n" });
  try {
    const tagged = (day: string, name: string, titles: string[]) =>
      dated(day, () => {
        titles.forEach((title, i) => commit(title, { [`${name}.md`]: `${i}\n` }));
        git("tag", name);
      });
    tagged("2030-01-10", "v1.0.0", ["docs: start"]);
    tagged("2030-02-10", "v1.1.0", ["feat: a cart", "fix: its total", "feat!: prices in cents", "docs: say so"]);
    tagged("2030-02-20", "v1.1.1", ["fix: a rounding"]);
    dated("2030-02-25", () => commit("feat: a wish list", { "wish.md": "x\n" }));
    git("push", "-q", "origin", "main", "--tags");
    await api("post", `/projects/${project.id}/releases`, { tag_name: "v1.1.0", name: "The cart", description: "" });

    await page.goto(`${web}/-/tags`);
    await expect(page.locator(".version-name")).toHaveText(["Next version", "v1.1.1", "v1.1.0", "v1.0.0"]);
    await expect(page.locator(".version.next")).toContainText("1 commit since v1.1.1");
    await expect(page.locator(".version-key")).toHaveText(/features\s*fixes\s*others/);
    await expect(version(page, "v1.1.1").locator(".pill")).toHaveText("latest");
    const cart = version(page, "v1.1.0");
    await expect(cart.locator(".version-came")).toHaveText(/4\scommits\s*1\sbreaking/);
    await expect(cart.getByRole("img", { name: "2 features, 1 fix and 1 other change" })).toBeVisible();
    await expect(cart).toContainText("Feb 10, 2030");
    await expect(cart.getByRole("link", { name: "The cart" })).toBeVisible();
    // as wide as it is many
    const wide = async (name: string) => (await version(page, name).locator(".version-bar").boundingBox())!.width;
    expect(await wide("v1.1.1")).toBeLessThan((await wide("v1.1.0")) / 2);

    // the last one waits for its release; an older one's is among its actions
    await expect(page.getByRole("link", { name: "Create release" })).toHaveCount(1);
    await expect(version(page, "v1.1.1").getByRole("link", { name: "Create release" })).toHaveAttribute("href", `${web}/-/releases/new?tag=v1.1.1`);
    await version(page, "v1.0.0").getByRole("button", { name: "Actions for v1.0.0" }).click();
    await expect(page.getByRole("menuitem")).toHaveText(["Create release", "See its commit", "Delete tag"]);
    await page.keyboard.press("Escape");

    // its source, a format each
    await cart.getByRole("button", { name: "Download the source of v1.1.0" }).click();
    await expect(page.getByRole("menuitem")).toHaveText(["zip", "tar.gz"]);
    const file = page.waitForEvent("download");
    await page.getByRole("menuitem", { name: "zip" }).click();
    expect((await file).suggestedFilename()).toMatch(/v1\.1\.0.*\.zip$/);

    // a search is about the tags alone; they stay in their order
    await page.getByPlaceholder("Filter tags").fill("1.1");
    await expect(page.locator(".version-name")).toHaveText(["v1.1.1", "v1.1.0"]);
    await page.getByPlaceholder("Filter tags").fill("");
    await expect(page.locator(".version.next")).toBeVisible();

    // one more, on what came since: nothing is left for the next one
    await page.getByRole("button", { name: "Create a tag" }).click();
    const making = page.getByRole("dialog", { name: "Create a tag" });
    await making.getByLabel("Tag name").fill("v1.2.0");
    await making.getByRole("button", { name: "Create tag" }).click();
    await expect(page.locator(".version-name")).toHaveText(["Next version", "v1.2.0", "v1.1.1", "v1.1.0", "v1.0.0"]);
    await expect(page.locator(".version.next")).toContainText("nothing new since v1.2.0");
    await expect(version(page, "v1.2.0").locator(".pill")).toHaveText("latest");

    // what it brought, in full
    await cart.getByRole("link", { name: "4 commits" }).click();
    await expect(page).toHaveURL(/\/-\/compare\/v1\.0\.0\.\.\.v1\.1\.0$/);
    await expect(page.locator(".flow-came .flow-name")).toHaveCount(4);
  } finally {
    await remove();
  }
});
