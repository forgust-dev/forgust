import { test, expect, at, freshProject, isMobile } from "./fixtures";
import type { Locator, Page } from "@playwright/test";

// Code navigation, search-based: a name in a file or a diff leads to where it is defined.

/** Click the middle of `word`'s second character in a line of code. */
async function clickWord(page: Page, line: Locator, word: string, modifiers?: ("Control" | "Meta")[]) {
  const box = await line.evaluate((el, word) => {
    const walk = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
    for (let n = walk.nextNode(); n; n = walk.nextNode()) {
      const i = n.textContent!.indexOf(word);
      if (i < 0) continue;
      const r = document.createRange();
      r.setStart(n, i + 1);
      r.setEnd(n, i + 2);
      const b = r.getBoundingClientRect();
      return { x: b.x + b.width / 2, y: b.y + b.height / 2 };
    }
    return null;
  }, word);
  expect(box, `${word} in the line`).not.toBeNull();
  // the mouse has no modifiers of its own: the keyboard holds them
  for (const m of modifiers ?? []) await page.keyboard.down(m);
  await page.mouse.click(box!.x, box!.y);
  for (const m of modifiers ?? []) await page.keyboard.up(m);
}

test("a name leads to its definition, in a file and in a diff", async ({ page }) => {
  const name = `helper${Date.now() % 1_000_000}`;
  const { project, web, api, remove } = await freshProject(page, "nav", {
    "main.rs": `mod util;\n\nfn main() {\n    let n = util::${name}();\n    println!("{n}");\n}\n`,
    "util.rs": `/// Seven.\npub fn ${name}() -> u32 {\n    7\n}\n`,
  });
  try {
    // the push is indexed a moment later
    await expect
      .poll(async () => (await (await page.request.get(`/api/v1/search/code?q=${name}&project_id=${project.id}`)).json()).files.length, { timeout: 30_000 })
      .toBe(2);

    // a click on the name: where it is defined, said to be search-based
    await page.goto(`${web}/-/blob/main/main.rs`);
    await clickWord(page, page.locator("#L4 .hs-x"), name);
    const card = page.getByRole("dialog", { name: `Definitions of ${name}` });
    await expect(card.getByText("Search-based")).toBeVisible();
    const item = card.getByRole("link", { name: /util\.rs/ });
    await expect(item).toContainText(`pub fn ${name}() -> u32 {`);
    await expect(item).toContainText("function · line 2");
    // the keyboard: the first definition has the focus, Enter goes there, Back comes back
    await expect(item).toBeFocused();
    await page.keyboard.press("Enter");
    await at(page, `${web}/-/blob/main/util.rs#L2`);
    await expect(page.locator(".code-line.target")).toContainText(`pub fn ${name}`);
    await page.goBack();
    await at(page, `${web}/-/blob/main/main.rs`);

    // a keyword is not a name: nothing opens, not even for a moment; Esc closes the card
    await page.evaluate(() => {
      const w = window as Window & { cardSeen?: boolean };
      w.cardSeen = false;
      new MutationObserver(() => (w.cardSeen ||= !!document.querySelector(".code-nav"))).observe(document.body, { childList: true, subtree: true });
    });
    const answered = page.waitForResponse((r) => r.url().includes("/code_nav/definitions"));
    await clickWord(page, page.locator("#L4 .hs-x"), "let");
    await answered;
    await expect(card).toHaveCount(0);
    expect(await page.evaluate(() => (window as Window & { cardSeen?: boolean }).cardSeen)).toBe(false);
    await clickWord(page, page.locator("#L4 .hs-x"), name);
    await expect(card).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(card).toHaveCount(0);

    // references: code search for the name as a word, in this project
    await clickWord(page, page.locator("#L4 .hs-x"), name);
    await card.getByRole("link", { name: "Find references" }).click();
    await expect(page).toHaveURL(/scope=code/);
    await expect(page.getByRole("region", { name: /main\.rs/ })).toBeVisible();
    await expect(page.getByRole("region", { name: /util\.rs/ })).toBeVisible();

    // Ctrl-click: straight to the one definition
    if (!isMobile(page)) {
      await page.goto(`${web}/-/blob/main/main.rs`);
      await clickWord(page, page.locator("#L4 .hs-x"), name, ["Control"]);
      await at(page, `${web}/-/blob/main/util.rs#L2`);
    }

    // a diff: both sides, each at its own commit
    const c = await api("post", `/projects/${project.id}/repository/commits`, {
      branch: "main",
      commit_message: "Call it twice",
      actions: [{ action: "update", file_path: "main.rs", content: `mod util;\n\nfn main() {\n    let n = util::${name}() + util::${name}();\n    println!("{n}");\n}\n` }],
    });
    await page.goto(`${web}/-/commit/${c.id}`);
    const removed = page.locator(".diff-line.del .hs-x", { hasText: name }).first();
    const added = page.locator(".diff-line.add .hs-x", { hasText: name }).first();
    await clickWord(page, removed, name);
    // the removed line's name, at the parent commit
    await expect(card.getByRole("link", { name: /util\.rs/ })).toHaveAttribute("href", new RegExp(`/-/blob/(?!${c.id})[0-9a-f]{40,64}/util\\.rs#L2$`));
    await page.keyboard.press("Escape");
    await clickWord(page, added, name);
    await expect(card.getByRole("link", { name: /util\.rs/ })).toHaveAttribute("href", new RegExp(`/-/blob/${c.id}/util\\.rs#L2$`));
    await card.getByRole("link", { name: /util\.rs/ }).click();
    await at(page, `${web}/-/blob/${c.id}/util.rs#L2`);
  } finally {
    await remove();
  }
});
