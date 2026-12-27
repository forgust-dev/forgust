import { type Page } from "@playwright/test";
import { expect, freshProject, test } from "./fixtures";

// What a merge request says of where it goes: open, the others its merge would put in conflict. What the
// server compares is in crates/forgust-server/tests/m3_merge_requests.rs; here, what the pages make of it.

type Fresh = Awaited<ReturnType<typeof freshProject>>;

/** A branch from `main`, one commit that writes `files`, and its merge request. */
async function opened({ git, commit, api, project }: Fresh, name: string, files: Record<string, string>): Promise<number> {
  git("checkout", "-q", "-b", name, "main");
  commit(`Say ${name}`, files);
  git("push", "-q", "origin", name);
  const { iid } = await api("post", `/projects/${project.id}/merge_requests`, { source_branch: name, title: `In ${name}` });
  await expect.poll(async () => (await api("get", `/projects/${project.id}/merge_requests/${iid}/merge_status`)).can_merge).toBe(true);
  return iid;
}

const box = (page: Page) => page.locator(".ready-card");
const clash = (page: Page) => box(page).locator(".checks li.warn");

test("a merge request says which others its merge puts in conflict, to whoever can merge it", async ({ page, browser }) => {
  test.slow();
  const on = await freshProject(page, "clash", { "README.md": "# Clash\n", "words.txt": "hello\n", "en/words.txt": "bye\n" }, { visibility: "public" });
  const { web, git, commit, api, project, remove } = on;
  try {
    const french = await opened(on, "bonjour", { "words.txt": "bonjour\n" });
    const spanish = await opened(on, "hola", { "words.txt": "hola\n", "en/words.txt": "adios\n" });

    await page.goto(`${web}/-/merge_requests/${french}`);
    await expect(clash(page)).toHaveText(`Merging it puts !${spanish} in conflict: both change words.txt`);
    // nothing is wrong with this one
    await expect(box(page)).toContainText("Ready to merge");
    await expect(box(page)).toContainText("2/2");
    await expect(box(page).locator(".mr-card-title.care")).toHaveCount(0);
    // the other one says the same
    await clash(page).getByRole("link", { name: `!${spanish}` }).click();
    await expect(page.locator(".mr-title")).toHaveText("In hola");
    await expect(clash(page)).toHaveText(`Merging it puts !${french} in conflict: both change words.txt`);

    // a third one, and the page says so by itself
    const german = await opened(on, "guten-tag", { "words.txt": "guten Tag\n", "en/words.txt": "auf Wiedersehen\n" });
    await expect(clash(page)).toHaveText(`Merging it puts !${german} and !${french} in conflict: they change en/words.txt and words.txt too`);
    // gone from one with its last conflict: the third is closed, the first says something else
    await api("post", `/projects/${project.id}/merge_requests/${german}/close`);
    git("checkout", "-q", "bonjour");
    commit("Say it elsewhere", { "words.txt": "hello\n", "fr.txt": "bonjour\n" });
    git("push", "-q", "origin", "bonjour");
    await expect(clash(page)).toHaveCount(0);
    await expect(box(page)).toContainText("Ready to merge");

    // who can't merge it has nothing to decide
    git("checkout", "-q", "-B", "bonjour", "HEAD~1");
    git("push", "-q", "-f", "origin", "bonjour");
    await expect(clash(page)).toHaveCount(1);
    const guest = await (await browser.newContext({ storageState: { cookies: [], origins: [] } })).newPage();
    await guest.goto(`${web}/-/merge_requests/${spanish}`);
    await expect(box(guest)).toContainText("No conflicts with main");
    await expect(clash(guest)).toHaveCount(0);
    await guest.context().close();
  } finally {
    await remove();
  }
});
