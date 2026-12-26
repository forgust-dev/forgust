// Comparing two refs is a way of reading the commits: what was read stays in its place, what it is compared
// with is chosen from a list, the address says both, and one click leads back.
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

test("from the commits to a comparison and back", async ({ page }) => {
  await page.goto(`${P}/-/commits/main`);
  await page.locator(".repo-toolbar").getByRole("link", { name: "Compare" }).click();
  await expect(page).toHaveURL(/\/-\/compare$/);
  await expect(boxes(page)).toHaveText(["main", "Choose…"]);
  await expect(page.getByText("Choose a branch, a tag or a commit to compare main with.")).toBeVisible();
  if (!isMobile(page)) {
    // still among the commits
    await expect(page.locator(".sidebar .side-link.active")).toHaveText(["Commits"]);
    await expect(page.locator(".breadcrumbs").getByRole("link", { name: "Commits" })).toBeVisible();
  }

  // Enter takes the first that matches; the address says what is compared
  await filter(page, 1, SEED.recent);
  await page.keyboard.press("Enter");
  await expect(page).toHaveURL(new RegExp(`/-/compare/${SEED.recent}\\.\\.\\.main$`));
  await expect(boxes(page)).toHaveText(["main", SEED.recent]);

  // swapped at once, its commit is there, and a merge request can be opened from it
  await page.getByRole("button", { name: "Swap the two" }).click();
  await expect(boxes(page)).toHaveText([SEED.recent, "main"]);
  await expect(page.locator(".commit-row")).toHaveCount(1);
  await expect(page.locator(".commit-row")).toContainText("Fix typo");
  await expect(page.getByRole("link", { name: "Open a merge request" })).toHaveAttribute("href", new RegExp(`source=${encodeURIComponent(SEED.recent)}&target=main`));
  await expect(page).toHaveTitle(new RegExp(`^main\\.\\.\\.${SEED.recent} · Compare`));

  // the boxes follow the address
  await page.goBack();
  await expect(boxes(page)).toHaveText(["main", SEED.recent]);
  await page.goForward();
  await expect(boxes(page)).toHaveText([SEED.recent, "main"]);

  await page.getByRole("link", { name: "Back to commits" }).click();
  await expect(page).toHaveURL(new RegExp(`/-/commits/${SEED.recent}$`));
});

test("many commits, a name with # and %, a tag, and a commit that is not there", async ({ page }) => {
  const odd = "fix/#12-100%";
  const { web, git, remove } = await freshProject(page, "compare", { "README.md": "# Compare\n" });
  try {
    git("tag", "v1.0");
    for (let i = 1; i <= 101; i++) git("commit", "-q", "--allow-empty", "-m", `Step ${i}`);
    git("checkout", "-q", "-b", odd);
    git("commit", "-q", "--allow-empty", "-m", "Fix the total");
    git("push", "-q", "origin", "main", odd, "v1.0");
    // the marks of more commits than the server takes at once: all asked, none refused
    const asked: number[] = [];
    page.on("response", (r) => {
      if (/\/(signatures|commit_statuses)\b/.test(r.url())) asked.push(r.status());
    });
    await page.goto(`${web}/-/compare/v1.0...main`);
    await expect(page.locator(".commit-row")).toHaveCount(101);
    await expect.poll(() => asked).toEqual([200, 200, 200, 200]);
    // a merge request does not go into a tag
    await expect(page.getByRole("link", { name: "Open a merge request" })).toHaveCount(0);

    await (await filter(page, 0, "#12")).getByRole("option", { name: odd }).click();
    await expect(page.locator(".commit-row").first()).toContainText("Fix the total");
    await expect(boxes(page)).toHaveText([odd, "v1.0"]);
    await page.reload();
    await expect(page.locator(".commit-row").first()).toContainText("Fix the total");

    // a commit is typed; the one that is not there is named, and another can be chosen
    await filter(page, 1, "abcdef12");
    await page.keyboard.press("Enter");
    await expect(page.getByText("abcdef12 is not a branch, a tag or a commit of this project.")).toBeVisible();
    await expect(boxes(page)).toHaveText([odd, "abcdef12"]);
  } finally {
    await remove();
  }
});
